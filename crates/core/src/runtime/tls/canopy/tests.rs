use std::collections::VecDeque;

use parking_lot::Mutex;
use rcgen::{CertificateSigningRequestParams, Issuer, KeyPair, PKCS_ECDSA_P256_SHA256};
use time::OffsetDateTime;

use super::*;
use crate::runtime::tls::{TlsCertOrigin, store};

const DAY: i64 = 86_400;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn response(state: &str, usable: bool) -> CertificateResponse {
    CertificateResponse::builder()
        .key_must_be_replaced(false)
        .key_should_be_replaced(false)
        .name("a.example.com".to_owned())
        .revoked(false)
        .state(state.to_owned())
        .usable(usable)
        .build()
}

// spec: TCAN#answers
#[test]
fn a_usable_chain_is_issued() {
    let mut r = response("issued", true);
    r.chain = Some("PEM".to_owned());
    assert_eq!(
        classify_response(&r),
        Answer::Issued {
            chain_pem: "PEM".to_owned()
        }
    );
}

// spec: TCAN#answers
#[test]
fn a_renewal_under_way_still_delivers_the_chain_in_hand() {
    let mut r = response("pending", true);
    r.chain = Some("PEM".to_owned());
    assert!(matches!(classify_response(&r), Answer::Issued { .. }));
}

// spec: TCAN#answers
#[test]
fn a_pending_order_is_pending() {
    assert_eq!(
        classify_response(&response("pending", false)),
        Answer::Pending
    );
}

// spec: TCAN#answers
#[test]
fn a_failed_order_carries_cannopys_reason_and_is_not_a_refusal() {
    let mut r = response("failed", false);
    r.last_error = Some("dns challenge timed out".to_owned());
    assert_eq!(
        classify_response(&r),
        Answer::OrderFailed {
            reason: "dns challenge timed out".to_owned()
        }
    );
}

// spec: TCAN#answers
// spec: CHAIN#refusal-handling
#[test]
fn a_state_the_runtime_does_not_know_is_neither_pending_nor_a_refusal() {
    match classify_response(&response("quarantined", false)) {
        Answer::Unavailable { reason } => assert!(reason.contains("quarantined"), "{reason}"),
        other => panic!("expected Unavailable, got {other:?}"),
    }
    // And the state Canopy named is text a relay chose, like every other.
    match classify_response(&response("pending\nERROR forged", false)) {
        Answer::Unavailable { reason } => {
            assert!(!reason.chars().any(char::is_control), "{reason:?}")
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

// spec: TCAN#revocation
#[test]
fn revoked_and_condemned_keys_call_for_a_new_key() {
    let mut revoked = response("revoked", false);
    revoked.revoked = true;
    assert!(matches!(
        classify_response(&revoked),
        Answer::Revoked { .. }
    ));

    let mut condemned = response("issued", true);
    condemned.key_must_be_replaced = true;
    condemned.chain = Some("PEM".to_owned());
    assert!(
        matches!(classify_response(&condemned), Answer::Revoked { .. }),
        "a condemned key is not served even while the chain is usable"
    );
}

/// A problem document as Canopy sends one: its `type` is a URI reference under
/// `/errors/`, not an absolute URL.
fn status(status: u16, slug: &str) -> RelayFailure {
    RelayFailure::Status {
        status,
        body: format!(
            r#"{{"type":"/errors/{slug}","title":"t","status":{status},"detail":"because {slug}"}}"#
        ),
    }
}

/// The same cause, named by something other than Canopy on the relay path.
fn from_elsewhere(status: u16, slug: &str) -> RelayFailure {
    RelayFailure::Status {
        status,
        body: format!(
            r#"{{"type":"https://gateway.example/errors/{slug}","title":"t","status":{status},"detail":"because {slug}"}}"#
        ),
    }
}

// spec: TCAN#answers
// spec: CHAIN#refusal-handling
#[test]
fn only_the_authoritys_own_no_is_a_refusal() {
    for failure in [
        status(403, "auth-insufficient-permissions"),
        status(403, "name-not-entitled"),
        status(403, "dns-name-denied"),
        status(409, "conflict"),
        status(409, "dns-name-type-mismatch"),
    ] {
        assert!(
            matches!(classify_failure(&failure), Answer::Refused { .. }),
            "{failure:?} is a refusal"
        );
    }
    assert!(
        matches!(
            classify_failure(&status(403, "name-not-entitled")),
            Answer::Refused { reason } if reason == "because name-not-entitled"
        ),
        "the reason is the one Canopy gave"
    );
}

// spec: TCAN#answers
// spec: CHAIN#refusal-handling
#[test]
fn trouble_that_may_pass_is_not_a_refusal() {
    for failure in [
        status(409, "name-management-paused"),
        // Canopy has no declaration of the name, which it asks an agent to wait
        // out rather than treat as a decision against it.
        status(403, "dns-name-undeclared"),
        status(409, "something-new"),
        status(403, "something-new"),
        RelayFailure::Status {
            status: 403,
            body: "<html>Forbidden by the gateway</html>".to_owned(),
        },
        status(412, "device-has-no-server"),
        status(500, "database"),
        status(429, "rate-limited"),
        RelayFailure::Status {
            status: 409,
            body: "not json".to_owned(),
        },
        RelayFailure::Unreachable("the host is not enrolled in Canopy".to_owned()),
    ] {
        assert!(
            matches!(classify_failure(&failure), Answer::Unavailable { .. }),
            "{failure:?} is not a refusal"
        );
    }
}

// spec: TCAN#answers
// spec: CHAIN#refusal-handling
#[test]
fn only_canopy_can_name_the_cause_of_a_refusal() {
    for slug in [
        "auth-insufficient-permissions",
        "name-not-entitled",
        "dns-name-denied",
        "conflict",
        "dns-name-type-mismatch",
    ] {
        let failure = from_elsewhere(if slug == "conflict" { 409 } else { 403 }, slug);
        assert!(
            matches!(classify_failure(&failure), Answer::Unavailable { .. }),
            "a cause under another authority's path is no word of Canopy's: {slug}"
        );
    }
    assert!(
        matches!(
            classify_failure(&from_elsewhere(400, "bad-request")),
            Answer::Unavailable { .. }
        ),
        "nor does it make the runtime's own request the thing at fault"
    );
}

// spec: TCAN#answers
#[test]
fn a_rejected_signing_request_is_the_runtimes_own_fault() {
    assert!(matches!(
        classify_failure(&status(400, "bad-request")),
        Answer::Malformed { .. }
    ));
}

// spec: TCAN#revocation
#[test]
fn a_condemned_key_calls_for_a_new_one() {
    assert!(matches!(
        classify_failure(&status(409, "certificate-key-compromised")),
        Answer::Revoked { .. }
    ));
}

/// A retired key is replaced, but its certificate is not revoked and Canopy has
/// not refused anything.
// spec: TCAN#answers
// spec: TCAN#key-replacement
#[test]
fn a_retired_key_calls_for_a_new_one_and_is_neither_refused_nor_revoked() {
    let answer = classify_failure(&status(409, "certificate-key-retired"));
    assert_eq!(
        answer,
        Answer::KeyRetired {
            reason: "because certificate-key-retired".to_owned()
        }
    );
    assert!(calls_for_new_key(&answer, false));

    let elsewhere = classify_failure(&from_elsewhere(409, "certificate-key-retired"));
    assert!(
        matches!(elsewhere, Answer::Unavailable { .. }),
        "{elsewhere:?}"
    );
    assert!(!calls_for_new_key(&elsewhere, false));
}

/// Canopy asking for a new key changes nothing about how the answer is read:
/// a usable chain is still issued, and a revocation is still a revocation.
// spec: TCAN#key-replacement
#[test]
fn a_flagged_answer_is_read_as_usual_and_calls_for_a_new_key_unless_revoked() {
    let mut issued = response("issued", true);
    issued.key_should_be_replaced = true;
    issued.chain = Some("PEM".to_owned());
    let answer = classify_response(&issued);
    assert!(matches!(answer, Answer::Issued { .. }), "{answer:?}");
    assert!(calls_for_new_key(&answer, issued.key_should_be_replaced));

    let mut pending = response("pending", false);
    pending.key_should_be_replaced = true;
    let answer = classify_response(&pending);
    assert_eq!(answer, Answer::Pending);
    assert!(calls_for_new_key(&answer, pending.key_should_be_replaced));

    let mut condemned = issued.clone();
    condemned.key_must_be_replaced = true;
    let mut revoked = issued.clone();
    revoked.revoked = true;
    for revoked in [condemned, revoked] {
        let answer = classify_response(&revoked);
        assert!(matches!(answer, Answer::Revoked { .. }), "{answer:?}");
        assert!(!calls_for_new_key(&answer, revoked.key_should_be_replaced));
    }

    let unflagged = response("issued", true);
    assert!(!calls_for_new_key(&classify_response(&unflagged), false));
}

#[derive(Clone)]
enum Reply {
    Pending,
    /// A chain for the key in the request, valid from `not_before` to
    /// `not_after`, in unix seconds.
    Issue {
        not_before: i64,
        not_after: i64,
    },
    /// A chain for some other key.
    IssueForOtherKey,
    Fail(RelayFailure),
    /// Canopy opened the order and it failed on its side.
    OrderFailed(String),
    Revoked,
    /// The answer `Reply` gives, with Canopy asking for the key to be replaced.
    Flagged(Box<Reply>),
}

struct Fake {
    replies: Mutex<VecDeque<Reply>>,
    seen: Mutex<Vec<Seen>>,
    ca: Issuer<'static, KeyPair>,
}

#[derive(Clone, Debug)]
struct Seen {
    name: String,
    csr_der: Vec<u8>,
    app_type: Option<String>,
}

impl Fake {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Fake Canopy CA");
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            seen: Mutex::new(Vec::new()),
            ca: Issuer::new(params, ca_key),
        }
    }

    fn push(&self, reply: Reply) {
        self.replies.lock().push_back(reply);
    }

    fn requests(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    fn sign(&self, csr_der: &[u8], not_before: i64, not_after: i64) -> String {
        let csr = rustls_pki_types::CertificateSigningRequestDer::from(csr_der.to_vec());
        let mut params = CertificateSigningRequestParams::from_der(&csr).unwrap();
        params.params.not_before = OffsetDateTime::from_unix_timestamp(not_before).unwrap();
        params.params.not_after = OffsetDateTime::from_unix_timestamp(not_after).unwrap();
        params.signed_by(&self.ca).unwrap().pem()
    }
}

impl CertificateRelay for &Fake {
    async fn request(
        &self,
        name: &str,
        csr_der_b64: &str,
        app_type: Option<&str>,
    ) -> std::result::Result<CertificateResponse, RelayFailure> {
        use base64::Engine as _;
        let csr_der = base64::engine::general_purpose::STANDARD
            .decode(csr_der_b64)
            .unwrap();
        self.seen.lock().push(Seen {
            name: name.to_owned(),
            csr_der: csr_der.clone(),
            app_type: app_type.map(str::to_owned),
        });
        let reply = self
            .replies
            .lock()
            .pop_front()
            .expect("the fake relay was asked more often than the test scripted");
        self.answer(name, &csr_der, reply)
    }
}

impl Fake {
    fn answer(
        &self,
        name: &str,
        csr_der: &[u8],
        reply: Reply,
    ) -> std::result::Result<CertificateResponse, RelayFailure> {
        let base = CertificateResponse::builder()
            .key_must_be_replaced(false)
            .key_should_be_replaced(false)
            .name(name.to_owned())
            .revoked(false);
        match reply {
            Reply::Pending => Ok(base.state("pending".to_owned()).usable(false).build()),
            Reply::Issue {
                not_before,
                not_after,
            } => Ok(base
                .state("issued".to_owned())
                .usable(true)
                .chain(self.sign(csr_der, not_before, not_after))
                .build()),
            Reply::IssueForOtherKey => {
                let other = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
                let csr = keypair::build_csr(&[name], &other).unwrap();
                Ok(base
                    .state("issued".to_owned())
                    .usable(true)
                    .chain(self.sign(&csr.der, now() - DAY, now() + 90 * DAY))
                    .build())
            }
            Reply::Fail(failure) => Err(failure),
            Reply::OrderFailed(reason) => {
                let mut response = base.state("failed".to_owned()).usable(false).build();
                response.last_error = Some(reason);
                Ok(response)
            }
            Reply::Revoked => Ok(CertificateResponse::builder()
                .key_must_be_replaced(false)
                .key_should_be_replaced(false)
                .name(name.to_owned())
                .revoked(true)
                .state("revoked".to_owned())
                .usable(false)
                .build()),
            Reply::Flagged(reply) => {
                let mut response = self.answer(name, csr_der, *reply)?;
                response.key_should_be_replaced = true;
                Ok(response)
            }
        }
    }
}

fn engine(fake: &Fake) -> (Engine<&Fake>, DbHandle) {
    let db = DbHandle::open_in_memory().unwrap();
    (
        Engine::new(db.clone(), Arc::new(Cipher::for_tests()), fake),
        db,
    )
}

fn ask(trigger: AttemptTrigger) -> Ask {
    Ask {
        hostname: "a.example.com".to_owned(),
        app_type: Some("tamanu".to_owned()),
        replacing: Identity::NONE,
        strategy: chain::Strategy::Canopy,
        since: now(),
        chain: vec![chain::Strategy::Canopy, chain::Strategy::Http01],
        canopy_responsible: true,
        trigger,
    }
}

fn canopy_rows(db: &DbHandle) -> Vec<TlsCertificate> {
    db.call(|db| {
        store::list_certificates(db)
            .unwrap()
            .into_iter()
            .filter(|c| c.origin == TlsCertOrigin::Canopy)
            .collect()
    })
}

fn chain_row(db: &DbHandle) -> Option<TlsChainRow> {
    db.call(|db| store::get_chain_row(db, "a.example.com").unwrap())
}

fn attempts(db: &DbHandle) -> Vec<(AttemptOutcome, Option<i64>, Option<String>)> {
    db.call(|db| {
        store::list_attempts(db, Some("a.example.com"), 50)
            .unwrap()
            .into_iter()
            .map(|a| (a.outcome, a.cert_id, a.error))
            .collect()
    })
}

// spec: TCAN#keys
// spec: TCAN#requests
// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn the_first_request_stores_a_key_and_opens_one_order() {
    let fake = Fake::new([Reply::Pending, Reply::Pending]);
    let (engine, db) = engine(&fake);

    assert_eq!(
        engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap(),
        Outcome::Pending
    );
    let rows = canopy_rows(&db);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, TlsCertState::CsrPending);
    assert_eq!(rows[0].key_type, KeyType::EcdsaP384);
    assert_eq!(
        rows[0].requested_hostnames.as_deref(),
        Some(&["a.example.com".to_owned()][..])
    );
    assert_eq!(attempts(&db), vec![(AttemptOutcome::Pending, None, None)]);
    assert!(chain_row(&db).unwrap().row.open_order_since.is_some());

    // Asking again collects; it neither opens a second order nor adds a log entry.
    assert_eq!(
        engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap(),
        Outcome::Pending
    );
    assert_eq!(
        canopy_rows(&db).len(),
        1,
        "the same key is asked about again"
    );
    assert_eq!(attempts(&db).len(), 1);
    let seen = fake.requests();
    assert_eq!(seen[0].name, "a.example.com");
    assert_eq!(seen[0].app_type.as_deref(), Some("tamanu"));
    let csr = CertificateSigningRequestParams::from_der(&seen[0].csr_der.clone().into()).unwrap();
    assert!(csr.public_key.algorithm() == &rcgen::PKCS_ECDSA_P384_SHA384);
}

// spec: TCAN#collection
// spec: TCAN#serving-and-observation
// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn a_collected_chain_is_stored_and_served() {
    let n = now();
    let fake = Fake::new([
        Reply::Pending,
        Reply::Issue {
            not_before: n - DAY,
            not_after: n + 90 * DAY,
        },
    ]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();

    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let Outcome::Issued { cert_id } = outcome else {
        panic!("expected a certificate, got {outcome:?}");
    };

    let rows = canopy_rows(&db);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, cert_id);
    assert_eq!(rows[0].state, TlsCertState::Active);
    let served = db
        .call(|db| store::find_active_for_hostname(db, "a.example.com"))
        .unwrap()
        .expect("the certificate serves its hostname");
    assert_eq!(served.id, cert_id);
    assert_eq!(served.origin, TlsCertOrigin::Canopy);

    assert_eq!(
        attempts(&db),
        vec![(AttemptOutcome::Success, Some(cert_id), None)],
        "one order is one entry, closed when the certificate arrived"
    );
    assert!(chain_row(&db).is_none(), "the cycle is over");
}

// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn a_chain_on_the_first_request_is_still_one_logged_attempt() {
    let n = now();
    let fake = Fake::new([Reply::Issue {
        not_before: n - DAY,
        not_after: n + 90 * DAY,
    }]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert_eq!(attempts(&db).len(), 1);
    assert_eq!(attempts(&db)[0].0, AttemptOutcome::Success);
}

fn renewing(db: &DbHandle) -> Ask {
    let cert = canopy_rows(db).remove(0);
    Ask {
        replacing: Identity {
            cert_id: Some(cert.id),
            not_after: cert.not_after,
        },
        trigger: AttemptTrigger::Renewal,
        ..ask(AttemptTrigger::Renewal)
    }
}

// spec: TCAN#collection
#[tokio::test]
async fn a_renewal_replaces_the_chain_under_the_same_key_once_it_lands() {
    let n = now();
    let first = Reply::Issue {
        not_before: n - 60 * DAY,
        not_after: n + 30 * DAY,
    };
    let fake = Fake::new([first.clone(), first]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let id = canopy_rows(&db)[0].id;

    // Canopy still holds the old chain: nothing newer has landed.
    assert_eq!(
        engine.ask(renewing(&db)).await.unwrap(),
        Outcome::Pending,
        "the chain in hand is not a renewal"
    );
    assert_eq!(canopy_rows(&db)[0].not_after, Some(n + 30 * DAY));
    let pending = attempts(&db);
    assert_eq!(
        pending[0].0,
        AttemptOutcome::Pending,
        "the renewal's order is open"
    );

    fake.push(Reply::Issue {
        not_before: n,
        not_after: n + 120 * DAY,
    });
    assert_eq!(
        engine.ask(renewing(&db)).await.unwrap(),
        Outcome::Issued { cert_id: id }
    );
    let rows = canopy_rows(&db);
    assert_eq!(rows.len(), 1, "same key, same row");
    assert_eq!(rows[0].not_after, Some(n + 120 * DAY));
    assert_eq!(attempts(&db)[0].0, AttemptOutcome::Success);
}

// spec: TCAN#keys
#[tokio::test]
async fn a_chain_for_some_other_key_is_not_stored() {
    let fake = Fake::new([Reply::IssueForOtherKey]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed(r) if r.contains("key")),
        "{outcome:?}"
    );
    assert_eq!(canopy_rows(&db)[0].state, TlsCertState::CsrPending);
}

// spec: CHAIN#refusal-handling
// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn a_refusal_moves_a_hostname_with_a_certificate_on_at_once() {
    let n = now();
    let fake = Fake::new([Reply::Issue {
        not_before: n - 60 * DAY,
        not_after: n + 30 * DAY,
    }]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    fake.push(Reply::Fail(status(403, "name-not-entitled")));

    let renewal = renewing(&db);
    let outcome = engine.ask(renewal.clone()).await.unwrap();
    assert!(matches!(outcome, Outcome::Refused(_)));

    let row = chain_row(&db).unwrap();
    assert_eq!(row.row.identity, renewal.replacing);
    assert_eq!(
        row.row.strategy,
        chain::Strategy::Http01,
        "the next strategy is responsible"
    );
    assert!(row.row.retry_not_before.is_some());
    assert_eq!(row.last_error.as_deref(), Some("because name-not-entitled"));
    let log = attempts(&db);
    assert_eq!(log[0].0, AttemptOutcome::Failure, "the refusal is logged");
}

// spec: CHAIN#hostnames-with-no-certificate
#[tokio::test]
async fn a_refusal_does_not_move_a_hostname_with_nothing_to_replace() {
    let fake = Fake::new([Reply::Fail(status(403, "name-not-entitled"))]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(matches!(outcome, Outcome::Refused(_)));
    let row = chain_row(&db).unwrap();
    assert_eq!(
        row.row.strategy,
        chain::Strategy::Canopy,
        "new hostnames do not fall back"
    );
    assert!(
        row.row.retry_not_before.is_some(),
        "but they are not asked every tick"
    );
}

// spec: CHAIN#refusal-handling
#[tokio::test]
async fn trouble_reaching_canopy_is_retried_and_leaves_no_attempt() {
    let fake = Fake::new([Reply::Fail(RelayFailure::Unreachable(
        "relay down".to_owned(),
    ))]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(matches!(outcome, Outcome::Failed(_)));
    let row = chain_row(&db).unwrap();
    assert_eq!(row.row.strategy, chain::Strategy::Canopy);
    assert_eq!(
        row.row.retry_not_before, None,
        "asked again on the next tick"
    );
    assert!(row.last_error.unwrap().contains("relay down"));
    assert!(
        attempts(&db).is_empty(),
        "a question that was not put is not an attempt"
    );
}

// spec: TCAN#answers
#[tokio::test]
async fn a_rejected_signing_request_is_not_asked_again_at_once() {
    let fake = Fake::new([Reply::Fail(status(400, "bad-request"))]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(matches!(outcome, Outcome::Rejected(_)));
    assert!(chain_row(&db).unwrap().row.retry_not_before.is_some());
}

// spec: TCAN#revocation
#[tokio::test]
async fn a_revocation_replaces_the_key_and_opens_a_new_order() {
    let n = now();
    let fake = Fake::new([Reply::Issue {
        not_before: n - 60 * DAY,
        not_after: n + 30 * DAY,
    }]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let old = canopy_rows(&db).remove(0);
    fake.push(Reply::Revoked);
    fake.push(Reply::Pending);

    let outcome = engine.ask(renewing(&db)).await.unwrap();
    assert!(matches!(outcome, Outcome::Replaced(_)), "{outcome:?}");

    let rows = canopy_rows(&db);
    let old_now = rows.iter().find(|r| r.id == old.id).unwrap();
    assert_eq!(old_now.state, TlsCertState::Revoked);
    assert!(
        old_now.key_ciphertext.is_empty(),
        "the condemned key is destroyed"
    );
    let new = rows.iter().find(|r| r.id != old.id).expect("a new key");
    assert_eq!(new.state, TlsCertState::CsrPending);
    assert!(
        db.call(|db| store::find_active_for_hostname(db, "a.example.com"))
            .unwrap()
            .is_none(),
        "a revoked certificate is not served"
    );

    let row = chain_row(&db).unwrap();
    assert_eq!(row.row.identity.cert_id, Some(old.id));
    assert_eq!(
        row.row.strategy,
        chain::Strategy::Http01,
        "the hostname passed to the next strategy at once"
    );
    assert!(row.row.open_order_since.is_some(), "the new order is open");
    let seen = fake.requests();
    assert_eq!(seen.len(), 3);
    assert_ne!(seen[0].csr_der, seen[2].csr_der);
}

// spec: TCAN#revocation
#[tokio::test]
async fn a_revocation_learnt_from_a_report_replaces_the_key_without_a_collection() {
    let n = now();
    let fake = Fake::new([
        Reply::Issue {
            not_before: n - 60 * DAY,
            not_after: n + 30 * DAY,
        },
        Reply::Pending,
    ]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let cert = canopy_rows(&db).remove(0);

    let spki = parse::leaf_spki_der(cert.cert_pem.as_deref().unwrap()).unwrap();
    let held = |fingerprint: String, revoked: bool| {
        bestool_canopy::schema::HeldCertificate::builder()
            .key_fingerprint(fingerprint)
            .key_must_be_replaced(false)
            .name("A.Example.com".to_owned())
            .revoked(revoked)
            .usable(!revoked)
            .build()
    };

    let condemned = db
        .call({
            let h = vec![
                held("00".repeat(32), true),
                held(key_fingerprint(&spki), false),
            ];
            move |db| condemned_by(db, &h)
        })
        .unwrap();
    assert!(
        condemned.is_empty(),
        "another key's revocation, and a held certificate in good standing"
    );

    let condemned = db
        .call({
            let h = vec![held(key_fingerprint(&spki), true)];
            move |db| condemned_by(db, &h)
        })
        .unwrap();
    assert_eq!(condemned.len(), 1);
    assert_eq!(condemned[0].cert_id, cert.id);

    engine
        .revoke_and_reorder(renewing(&db), cert.id, condemned[0].reason.clone())
        .await
        .unwrap();
    let rows = canopy_rows(&db);
    assert_eq!(
        rows.iter().find(|r| r.id == cert.id).unwrap().state,
        TlsCertState::Revoked
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r.state == TlsCertState::CsrPending)
            .count(),
        1
    );
}

// spec: TCAN#keys
// spec: CHAIN#fall-through
#[tokio::test]
async fn a_restart_between_the_request_and_the_collection_finds_the_same_key_and_position() {
    let fake = Fake::new([
        Reply::Pending,
        Reply::Fail(status(403, "name-not-entitled")),
        Reply::Pending,
    ]);
    let db = DbHandle::open_in_memory().unwrap();
    let first = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &fake);
    first.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let key_row = canopy_rows(&db)[0].id;
    drop(first);

    // Everything the first engine knew was in memory it no longer has.
    let second = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &fake);
    let outcome = second.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(matches!(outcome, Outcome::Refused(_)));
    assert_eq!(canopy_rows(&db).len(), 1, "no second key was made");
    assert_eq!(canopy_rows(&db)[0].id, key_row);
    let seen = fake.requests();
    assert_eq!(seen.len(), 2);

    // The refusal was recorded, and a third engine finds it where it was left.
    let third = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &fake);
    third.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let row = chain_row(&db).unwrap();
    assert_eq!(
        row.last_error, None,
        "the later answer replaced the earlier reason"
    );
    assert_eq!(canopy_rows(&db).len(), 1);
}

// spec: TLS#coverage
#[tokio::test]
async fn a_chain_naming_more_than_was_asked_for_is_not_stored() {
    struct Wide(Fake);
    impl CertificateRelay for &Wide {
        async fn request(
            &self,
            name: &str,
            csr_der_b64: &str,
            app_type: Option<&str>,
        ) -> std::result::Result<CertificateResponse, RelayFailure> {
            use base64::Engine as _;
            let der = base64::engine::general_purpose::STANDARD
                .decode(csr_der_b64)
                .unwrap();
            let csr = rustls_pki_types::CertificateSigningRequestDer::from(der);
            let mut params = CertificateSigningRequestParams::from_der(&csr).unwrap();
            params.params.subject_alt_names = vec![
                rcgen::SanType::DnsName(name.try_into().unwrap()),
                rcgen::SanType::DnsName("other.example.com".try_into().unwrap()),
            ];
            let _ = app_type;
            let pem = params.signed_by(&self.0.ca).unwrap().pem();
            Ok(CertificateResponse::builder()
                .key_must_be_replaced(false)
                .key_should_be_replaced(false)
                .name(name.to_owned())
                .revoked(false)
                .state("issued".to_owned())
                .usable(true)
                .chain(pem)
                .build())
        }
    }

    let wide = Wide(Fake::new([]));
    let db = DbHandle::open_in_memory().unwrap();
    let engine = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &wide);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed(r) if r.contains("other.example.com")),
        "{outcome:?}"
    );
    assert_eq!(canopy_rows(&db)[0].state, TlsCertState::CsrPending);
    assert!(
        db.call(|db| store::find_active_for_hostname(db, "other.example.com"))
            .unwrap()
            .is_none()
    );
}

// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn an_order_is_one_attempt_even_when_its_position_is_rewritten_under_it() {
    let fake = Fake::new([Reply::Pending, Reply::Pending]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert_eq!(attempts(&db).len(), 1);

    // A position written without the open order, as a restarted cycle writes it.
    db.call(|db| {
        store::put_chain_row(
            db,
            "a.example.com",
            &chain::Row {
                identity: Identity::NONE,
                strategy: chain::Strategy::Canopy,
                since: 1,
                open_order_since: None,
                retry_not_before: None,
            },
            None,
        )
        .unwrap()
    });
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert_eq!(
        attempts(&db).len(),
        1,
        "the open attempt is not opened twice"
    );
}

// spec: TCAN#collection
#[tokio::test]
async fn a_chain_whose_validity_has_not_begun_is_not_stored() {
    let n = now();
    let fake = Fake::new([Reply::Issue {
        not_before: n + DAY,
        not_after: n + 90 * DAY,
    }]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed(r) if r.contains("not valid yet")),
        "{outcome:?}"
    );
    assert_eq!(canopy_rows(&db)[0].state, TlsCertState::CsrPending);
}

// spec: CHAIN#hostnames-with-no-certificate
#[tokio::test]
async fn a_failed_order_waits_out_the_same_cadence_a_refusal_does() {
    let fake = Fake::new([Reply::OrderFailed("dns challenge timed out".to_owned())]);
    let (engine, db) = engine(&fake);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert!(matches!(outcome, Outcome::Failed(_)));
    let row = chain_row(&db).unwrap();
    assert!(
        row.row.retry_not_before.is_some(),
        "a failing order is not asked again every tick"
    );
    assert_eq!(row.last_error.as_deref(), Some("dns challenge timed out"));
}

// spec: TCAN#answers
#[test]
fn what_canopy_says_cannot_forge_a_log_line_or_run_off_the_screen() {
    let forged = RelayFailure::Status {
        status: 403,
        body: r#"{"type":"/errors/name-not-entitled","detail":"no\n\u001b[31mERROR forged"}"#
            .to_owned(),
    };
    let Answer::Refused { reason } = classify_failure(&forged) else {
        panic!("a 403 for a name not entitled is a refusal");
    };
    assert!(!reason.contains('\n'), "{reason:?}");
    assert!(!reason.chars().any(char::is_control), "{reason:?}");
    assert!(
        reason.contains("forged"),
        "the text itself is kept: {reason:?}"
    );

    let mut long = response("failed", false);
    long.last_error = Some("x".repeat(5_000));
    let Answer::OrderFailed { reason } = classify_response(&long) else {
        panic!("a failed order");
    };
    assert_eq!(reason.len(), REASON_LIMIT);

    let unreachable = RelayFailure::Unreachable("gone\r\nfaked".to_owned());
    let Answer::Unavailable { reason } = classify_failure(&unreachable) else {
        panic!("unreachable");
    };
    assert!(!reason.chars().any(char::is_control), "{reason:?}");
}

// spec: TCAN#attempt-log-entries
// spec: TLS#retry-blocks-and-retries
#[tokio::test]
async fn a_retry_while_an_order_is_open_does_not_strand_its_attempt() {
    let fake = Fake::new([Reply::Pending]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    assert_eq!(attempts(&db).len(), 1);

    // An operator retry restarts the cycle, writing a position that carries no
    // open order while one is in fact open.
    db.call(|db| {
        store::set_force_retry(db, "a.example.com").unwrap();
        store::start_cycle_for_force_retry(
            db,
            "a.example.com",
            Identity::NONE,
            chain::Strategy::Canopy,
            10,
        )
        .unwrap();
    });

    fake.push(Reply::Fail(status(403, "name-not-entitled")));
    engine.ask(ask(AttemptTrigger::Manual)).await.unwrap();

    let log = attempts(&db);
    assert_eq!(
        log.len(),
        1,
        "no second entry was opened for the same order"
    );
    assert_eq!(
        log[0].0,
        AttemptOutcome::Failure,
        "and the one that was open is closed rather than left pending for ever"
    );
}

// spec: TCAN#revocation
#[tokio::test]
async fn a_revocation_leaves_its_replacement_outstanding() {
    let n = now();
    let fake = Fake::new([
        Reply::Issue {
            not_before: n - 60 * DAY,
            not_after: n + 30 * DAY,
        },
        Reply::Revoked,
        Reply::Fail(RelayFailure::Unreachable("relay down".to_owned())),
    ]);
    let (engine, db) = engine(&fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();

    // The replacement request fails outright, so nothing about the order was
    // learnt: it stays outstanding for the next tick to ask about.
    engine.ask(renewing(&db)).await.unwrap();
    let row = chain_row(&db).unwrap();
    assert!(
        row.row.open_order_since.is_some(),
        "the replacement is still outstanding after a request that reached no one"
    );
    assert_eq!(
        row.row.strategy,
        chain::Strategy::Http01,
        "and the hostname serves on the next strategy"
    );
}

// spec: TLS#coverage
#[tokio::test]
async fn the_names_of_a_certificate_that_was_not_asked_for_are_tidied_too() {
    struct Forging(Fake);
    impl CertificateRelay for &Forging {
        async fn request(
            &self,
            name: &str,
            csr_der_b64: &str,
            _app_type: Option<&str>,
        ) -> std::result::Result<CertificateResponse, RelayFailure> {
            use base64::Engine as _;
            let der = base64::engine::general_purpose::STANDARD
                .decode(csr_der_b64)
                .unwrap();
            let csr = rustls_pki_types::CertificateSigningRequestDer::from(der);
            let mut params = CertificateSigningRequestParams::from_der(&csr).unwrap();
            // A DNS name is IA5String, which a control character fits inside.
            params.params.subject_alt_names = vec![rcgen::SanType::DnsName(
                "other.example.com\nERROR forged".try_into().unwrap(),
            )];
            let pem = params.signed_by(&self.0.ca).unwrap().pem();
            Ok(CertificateResponse::builder()
                .key_must_be_replaced(false)
                .key_should_be_replaced(false)
                .name(name.to_owned())
                .revoked(false)
                .state("issued".to_owned())
                .usable(true)
                .chain(pem)
                .build())
        }
    }

    let forging = Forging(Fake::new([]));
    let db = DbHandle::open_in_memory().unwrap();
    let engine = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &forging);
    let outcome = engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let Outcome::Failed(reason) = &outcome else {
        panic!("expected a refusal to store it, got {outcome:?}");
    };
    assert!(!reason.chars().any(char::is_control), "{reason:?}");
    assert_eq!(canopy_rows(&db)[0].state, TlsCertState::CsrPending);
}

fn served(db: &DbHandle) -> Option<i64> {
    db.call(|db| store::find_active_for_hostname(db, "a.example.com"))
        .unwrap()
        .map(|c| c.id)
}

fn spki_of(csr_der: &[u8]) -> Vec<u8> {
    use rcgen::PublicKeyData as _;
    CertificateSigningRequestParams::from_der(&csr_der.to_vec().into())
        .unwrap()
        .public_key
        .subject_public_key_info()
}

/// A hostname served by a Canopy certificate whose window is `not_before` to
/// `not_after`, and the engine that stored it.
async fn serving(fake: &Fake, not_before: i64, not_after: i64) -> (Engine<&Fake>, DbHandle, i64) {
    fake.push(Reply::Issue {
        not_before,
        not_after,
    });
    let (engine, db) = engine(fake);
    engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap();
    let id = canopy_rows(&db)[0].id;
    (engine, db, id)
}

/// Canopy asking for a new key while it still holds the old key's certificate:
/// a new P-384 key is asked about at once, and the old certificate serves
/// until the new key's supersedes it.
// spec: TCAN#key-replacement
// spec: TCAN#keys
#[tokio::test]
async fn a_flagged_answer_replaces_the_key_while_the_certificate_serves() {
    let n = now();
    let fake = Fake::new([]);
    let (engine, db, old) = serving(&fake, n - 60 * DAY, n + 30 * DAY).await;
    fake.push(Reply::Flagged(Box::new(Reply::Issue {
        not_before: n - 60 * DAY,
        not_after: n + 30 * DAY,
    })));
    fake.push(Reply::Pending);

    assert_eq!(engine.ask(renewing(&db)).await.unwrap(), Outcome::Pending);
    let seen = fake.requests();
    assert_eq!(
        seen.len(),
        3,
        "the flagged answer is followed by one request"
    );
    assert_eq!(spki_of(&seen[1].csr_der), spki_of(&seen[0].csr_der));
    assert_ne!(
        spki_of(&seen[2].csr_der),
        spki_of(&seen[1].csr_der),
        "the request after the flag names a new key"
    );
    let rows = canopy_rows(&db);
    let new = rows.iter().find(|r| r.id != old).expect("a new key");
    assert_eq!(new.state, TlsCertState::CsrPending);
    assert_eq!(new.key_type, KeyType::EcdsaP384);
    let old_row = rows.iter().find(|r| r.id == old).unwrap();
    assert_eq!(old_row.state, TlsCertState::Active);
    assert!(!old_row.key_ciphertext.is_empty(), "the old key is kept");
    assert_eq!(
        served(&db),
        Some(old),
        "the old certificate goes on serving"
    );
    let row = chain_row(&db).unwrap();
    assert_eq!(row.row.identity.cert_id, Some(old));
    assert!(
        row.row.open_order_since.is_some(),
        "the new key's order is open"
    );
    assert!(
        attempts(&db)
            .iter()
            .all(|(outcome, _, _)| *outcome != AttemptOutcome::Failure),
        "nothing failed"
    );

    // The next tick asks about the new key, and its certificate supersedes the
    // old one.
    let new_id = new.id;
    fake.push(Reply::Issue {
        not_before: n - DAY,
        not_after: n + 89 * DAY,
    });
    assert_eq!(
        engine.ask(renewing(&db)).await.unwrap(),
        Outcome::Issued { cert_id: new_id }
    );
    assert_eq!(
        spki_of(&fake.requests()[3].csr_der),
        spki_of(&seen[2].csr_der)
    );
    assert_eq!(served(&db), Some(new_id));
    let rows = canopy_rows(&db);
    assert_eq!(
        rows.iter().find(|r| r.id == old).unwrap().state,
        TlsCertState::Superseded
    );
    assert!(chain_row(&db).is_none(), "the cycle is over");
}

/// A renewal Canopy carried out with the old key is stored, and the new key is
/// asked about from then on, on the stored certificate's own clock.
// spec: TCAN#key-replacement
// spec: CHAIN#cycles
#[tokio::test]
async fn a_flagged_renewal_is_stored_and_the_new_key_asked_about_from_then_on() {
    let n = now();
    let fake = Fake::new([]);
    let (engine, db, old) = serving(&fake, n - 60 * DAY, n + 30 * DAY).await;
    fake.push(Reply::Flagged(Box::new(Reply::Issue {
        not_before: n - DAY,
        not_after: n + 89 * DAY,
    })));
    fake.push(Reply::Pending);

    assert_eq!(engine.ask(renewing(&db)).await.unwrap(), Outcome::Pending);
    let rows = canopy_rows(&db);
    let renewed = rows.iter().find(|r| r.id == old).unwrap();
    assert_eq!(
        renewed.not_after,
        Some(n + 89 * DAY),
        "the renewal is stored"
    );
    assert_eq!(served(&db), Some(old));
    let new = rows.iter().find(|r| r.id != old).expect("a new key");
    assert_eq!(new.state, TlsCertState::CsrPending);

    let row = chain_row(&db).unwrap().row;
    assert_eq!(row.identity.cert_id, Some(old));
    assert_eq!(row.identity.not_after, Some(n + 89 * DAY));
    assert!(row.open_order_since.is_some());
    let renewal_point = renewal_point_for(Some(n - DAY), Some(n + 89 * DAY));
    assert_eq!(row.since, renewal_point);

    // The open order has the hostname asked about now, and nothing after Canopy
    // is reached sooner than the renewed certificate's renewal point
    // would have it.
    let serving = chain::Serving {
        identity: row.identity,
        renewal_point,
    };
    let chain = [chain::Strategy::Canopy, chain::Strategy::Http01];
    let inputs = |row| chain::Inputs {
        chain: &chain,
        now: n,
        serving: Some(serving),
        expired_at: None,
        row,
        canopy_not_enrolled: false,
        force: false,
    };
    let cycle = chain::resolve(&inputs(Some(&row)));
    assert_eq!(
        cycle,
        chain::Cycle::Idle {
            next_cycle_at: renewal_point,
            open_order: true,
        },
        "the order is for the cycle that starts when the stored renewal is due"
    );
    assert_eq!(
        chain::proxy_from(&chain, Some(serving), &cycle),
        chain::proxy_from(&chain, Some(serving), &chain::resolve(&inputs(None))),
    );
}

// spec: TCAN#key-replacement
// spec: TCAN#attempt-log-entries
#[tokio::test]
async fn a_new_keys_order_is_open_though_its_first_request_goes_unanswered() {
    enum End {
        Answer(Reply),
        Deregistration,
    }
    let n = now();
    for end in [
        End::Answer(Reply::Fail(status(403, "name-not-entitled"))),
        End::Answer(Reply::OrderFailed("no zone".to_owned())),
        End::Deregistration,
    ] {
        let fake = Fake::new([]);
        let (engine, db, old) = serving(&fake, n - 60 * DAY, n + 30 * DAY).await;
        fake.push(Reply::Flagged(Box::new(Reply::Issue {
            not_before: n - DAY,
            not_after: n + 89 * DAY,
        })));
        fake.push(Reply::Fail(RelayFailure::Unreachable(
            "timed out".to_owned(),
        )));
        engine.ask(renewing(&db)).await.unwrap();
        assert_eq!(canopy_rows(&db).len(), 2, "the new key was made");

        let row = chain_row(&db).unwrap().row;
        assert_eq!(row.identity.cert_id, Some(old));
        assert!(row.open_order_since.is_some(), "so it is asked about again");
        let logged = attempts(&db).len();

        let again = Ask {
            replacing: row.identity,
            since: row.since,
            canopy_responsible: false,
            ..ask(AttemptTrigger::Renewal)
        };
        for _ in 0..2 {
            fake.push(Reply::Pending);
            engine.ask(again.clone()).await.unwrap();
            let attempts = attempts(&db);
            assert_eq!(attempts.len(), logged + 1, "one entry for the order");
            assert_eq!(attempts[0].0, AttemptOutcome::Pending);
        }

        match end {
            End::Answer(reply) => {
                fake.push(reply);
                engine.ask(again).await.unwrap();
            }
            End::Deregistration => db.call(|db| store::discard_canopy_orders(db)).unwrap(),
        }
        assert_eq!(chain_row(&db).unwrap().row.open_order_since, None);
        let attempts = attempts(&db);
        assert_eq!(attempts.len(), logged + 1);
        assert_eq!(attempts[0].0, AttemptOutcome::Failure);
        assert_eq!(served(&db), Some(old));
    }
}

/// A retired key's certificate is neither revoked nor refused: it goes on
/// serving while a new key is asked about.
// spec: TCAN#key-replacement
// spec: TCAN#answers
#[tokio::test]
async fn a_retired_key_is_replaced_and_its_certificate_goes_on_serving() {
    let n = now();
    let fake = Fake::new([]);
    let (engine, db, old) = serving(&fake, n - 60 * DAY, n + 30 * DAY).await;
    fake.push(Reply::Fail(status(409, "certificate-key-retired")));
    fake.push(Reply::Pending);

    assert_eq!(engine.ask(renewing(&db)).await.unwrap(), Outcome::Pending);
    let rows = canopy_rows(&db);
    let old_row = rows.iter().find(|r| r.id == old).unwrap();
    assert_eq!(old_row.state, TlsCertState::Active);
    assert!(!old_row.key_ciphertext.is_empty());
    assert_eq!(served(&db), Some(old));
    let new = rows.iter().find(|r| r.id != old).expect("a new key");
    assert_eq!(new.state, TlsCertState::CsrPending);
    let row = chain_row(&db).unwrap().row;
    assert_eq!(row.identity.cert_id, Some(old));
    assert_eq!(
        row.strategy,
        chain::Strategy::Canopy,
        "nothing moved the hostname on"
    );
    assert_eq!(row.retry_not_before, None);
    assert!(row.open_order_since.is_some());
    assert!(
        attempts(&db)
            .iter()
            .all(|(outcome, _, _)| *outcome != AttemptOutcome::Failure),
        "a retirement is not a failure"
    );
}

/// A key replaced before any certificate was issued for it is retired, so it
/// is never asked about again.
// spec: TCAN#key-replacement
#[tokio::test]
async fn a_key_replaced_before_it_was_issued_for_is_retired() {
    let fake = Fake::new([Reply::Flagged(Box::new(Reply::Pending)), Reply::Pending]);
    let (engine, db) = engine(&fake);

    assert_eq!(
        engine.ask(ask(AttemptTrigger::OnDemand)).await.unwrap(),
        Outcome::Pending
    );
    let mut rows = canopy_rows(&db);
    rows.sort_by_key(|r| r.id);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].state, TlsCertState::Superseded);
    assert_eq!(rows[1].state, TlsCertState::CsrPending);
    let key = db
        .call(|db| store::find_canopy_key(db, "a.example.com"))
        .unwrap()
        .unwrap();
    assert_eq!(key.id, rows[1].id, "the new key is the hostname's key");
}

/// A restart after the flagged answer is recorded and before the new key is
/// made asks with the old key again, and Canopy's answer calls for the new key
/// again.
// spec: TCAN#key-replacement
#[tokio::test]
async fn a_restart_before_the_new_key_is_made_replaces_it_on_the_next_answer() {
    let n = now();
    let fake = Fake::new([]);
    let (engine, db, old) = serving(&fake, n - 60 * DAY, n + 30 * DAY).await;

    // The flagged answer is recorded, and the engine stops before the new key.
    let key = engine.key_for("a.example.com").unwrap();
    let old_spki = key.spki.clone();
    let renew = renewing(&db);
    let applied = db
        .call(move |db| db.atomically(|db| apply(db, &renew, &key, Answer::Pending, true, n)))
        .unwrap();
    assert!(matches!(applied, ApplyResult::Rekey { key_id, .. } if key_id == old));
    drop(engine);
    assert_eq!(canopy_rows(&db).len(), 1, "no new key was made");

    let restarted = Engine::new(db.clone(), Arc::new(Cipher::for_tests()), &fake);
    fake.push(Reply::Flagged(Box::new(Reply::Pending)));
    fake.push(Reply::Pending);
    assert_eq!(
        restarted.ask(renewing(&db)).await.unwrap(),
        Outcome::Pending
    );
    let seen = fake.requests();
    assert_eq!(
        spki_of(&seen[1].csr_der),
        old_spki,
        "asked with the old key"
    );
    assert_ne!(spki_of(&seen[2].csr_der), old_spki, "then with a new one");
    assert_eq!(canopy_rows(&db).len(), 2);
    assert_eq!(served(&db), Some(old));
}
