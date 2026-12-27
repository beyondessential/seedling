use std::time::Duration;

use secrecy::SecretString;
use seedling_protocol::names::AppName;

use super::*;
use crate::runtime::{
    db::Db,
    faults::{self, FaultRecord},
    site_ingress_attachments::AttachmentProtocol,
    tls::{
        DnsProviderKind, KeyType, TlsCertAttempt, TlsCertState,
        chain::{Cycle, Identity, Row},
        state::{ChainEnv, Declarer, ManagedIngress, ProxyHolding},
        store::{CertMetadata, NewCertificate},
        test_support::{attach_redirect, self_signed_pem, tailnet_ingress},
    },
};

const HOST: &str = "shop.example.com";
const DAY: i64 = 86_400;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Issues what it is asked for, or fails, as it is told to.
#[derive(Default)]
struct Fake {
    /// What the next issuances answer; one with nothing queued succeeds.
    failures: Mutex<Vec<&'static str>>,
    zones: Mutex<Option<Result<Vec<String>, String>>>,
    zone_reads: Mutex<usize>,
    asked: Mutex<Vec<(Strategy, String)>>,
    /// Issuances wait on this when it is set.
    gate: Option<Arc<Notify>>,
}

impl Fake {
    async fn issue(
        &self,
        db: &DbHandle,
        strategy: Strategy,
        origin: TlsCertOrigin,
        hostname: &str,
    ) -> Result<Issued, String> {
        self.asked.lock().push((strategy, hostname.to_owned()));
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        if let Some(why) = self.failures.lock().pop() {
            return Err(why.to_owned());
        }
        let (host, not_after) = (hostname.to_owned(), now() + 89 * DAY);
        let cert_id =
            db.call(move |db| insert_cert(db, &host, origin, now() - DAY, now() + 89 * DAY));
        Ok(Issued { cert_id, not_after })
    }

    fn holds(&self, zones: Result<&[&str], &str>) {
        *self.zones.lock() = Some(match zones {
            Ok(zones) => Ok(zones.iter().map(|z| (*z).to_owned()).collect()),
            Err(e) => Err(e.to_owned()),
        });
    }
}

impl Authorities for Fake {
    fn acme<'a>(
        &'a self,
        db: &'a DbHandle,
        _: &'a Cipher,
        params: IssueParams<'a>,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(self.issue(db, Strategy::Acme, TlsCertOrigin::AcmeDns, params.hostname))
    }

    fn tailscale<'a>(
        &'a self,
        db: &'a DbHandle,
        _: &'a Arc<Cipher>,
        hostname: &'a str,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(self.issue(db, Strategy::Tailscale, TlsCertOrigin::Tailscale, hostname))
    }

    fn zones<'a>(&'a self, _: &'a DnsProviderEntry) -> BoxFuture<'a, Result<Vec<String>, String>> {
        *self.zone_reads.lock() += 1;
        let zones = self
            .zones
            .lock()
            .clone()
            .unwrap_or_else(|| Ok(vec!["example.com".to_owned()]));
        Box::pin(std::future::ready(zones))
    }
}

/// One app ingress declaring [`HOST`], and whatever site ingresses are stored.
struct World {
    db: DbHandle,
    canopy: bool,
}

impl Environment for World {
    fn gather(&self) -> Option<(Vec<ManagedIngress>, ChainEnv)> {
        let mut managed = vec![ManagedIngress {
            declarer: Declarer::Ingress {
                app: AppName::new_unchecked("shop"),
                name: "web".to_owned(),
            },
            hostname: HOST.to_owned(),
        }];
        managed.extend(
            self.db
                .call(crate::runtime::tls::site::list)
                .unwrap()
                .into_iter()
                .filter(|s| s.declares())
                .map(|s| ManagedIngress {
                    declarer: Declarer::SiteIngress(s.name),
                    hostname: s.hostname,
                }),
        );
        let types = self
            .canopy
            .then(|| "tamanu".to_owned())
            .into_iter()
            .collect();
        let env = ChainEnv {
            known: true,
            canopy_not_enrolled: false,
            canopy_types: BTreeMap::from([(HOST.to_owned(), types)]),
            proxy: managed
                .iter()
                .map(|m| (m.hostname.clone(), ProxyHolding::Nothing))
                .collect(),
        };
        Some((managed, env))
    }

    fn holding(&self, _: &str) -> ProxyHolding {
        ProxyHolding::Nothing
    }
}

struct Bed {
    db: DbHandle,
    fake: Arc<Fake>,
    coordinator: Arc<Coordinator>,
}

impl Bed {
    /// A host with a contact email and the provider `p`, never read.
    fn new() -> Self {
        Self::with(Fake::default(), false)
    }

    fn with(fake: Fake, canopy: bool) -> Self {
        let db = DbHandle::open_in_memory().unwrap();
        db.call(|db| {
            store::set_contact_email(db, "ops@example.com").unwrap();
            add_provider(db, "secret");
        });
        Self::on(db, Arc::new(fake), canopy)
    }

    fn on(db: DbHandle, fake: Arc<Fake>, canopy: bool) -> Self {
        let coordinator = Coordinator::with_authorities(
            db.clone(),
            Arc::new(Cipher::for_tests()),
            Arc::clone(&fake) as _,
        );
        coordinator.set_environment(Arc::new(World {
            db: db.clone(),
            canopy,
        }));
        Self {
            db,
            fake,
            coordinator,
        }
    }

    /// As after a restart: the same store, and nothing held in memory.
    fn restarted(&self, canopy: bool) -> Self {
        Self::on(self.db.clone(), Arc::clone(&self.fake), canopy)
    }

    async fn read_zones(&self) {
        self.coordinator.read_every_provider(&Notify::new()).await;
    }

    /// One reconciler tick, and the issuances it starts.
    async fn tick(&self) {
        self.coordinator.forget_chain_state();
        self.coordinator.drive();
        while !self.coordinator.in_flight.0.lock().is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    fn decision(&self, hostname: &str) -> ChainDecision {
        self.coordinator.forget_chain_state();
        self.coordinator
            .chain_decisions(Some(hostname))
            .expect("the state can be read")
            .remove(hostname)
            .expect("the hostname is managed")
    }

    fn attempts(&self) -> Vec<TlsCertAttempt> {
        self.db
            .call(|db| store::list_attempts(db, None, 50).unwrap())
    }

    fn row(&self) -> Option<Row> {
        self.db
            .call(|db| store::get_chain_row(db, HOST).unwrap())
            .map(|r| r.row)
    }

    fn faults(&self, kind: &'static str) -> Vec<FaultRecord> {
        self.db.call(move |db| {
            let mut faults = faults::list_active_faults(db, None).unwrap();
            faults.retain(|f| f.kind == kind);
            faults
        })
    }

    fn pin(&self, strategy: Strategy) {
        self.db
            .call(move |db| store::set_policy(db, HOST, strategy, None).unwrap());
    }

    fn cert(&self, origin: TlsCertOrigin, not_before: i64, not_after: i64) -> i64 {
        self.db
            .call(move |db| insert_cert(db, HOST, origin, not_before, not_after))
    }
}

fn add_provider(db: &Db, secret: &str) {
    let config = SecretString::new(
        format!(
            r#"{{"access_key_id":"AKIA","secret_access_key":"{secret}","region":"us-east-1"}}"#
        )
        .into(),
    );
    store::upsert_dns_provider(
        db,
        &Cipher::for_tests(),
        "p",
        DnsProviderKind::Route53,
        &config,
    )
    .unwrap();
}

fn insert_cert(
    db: &Db,
    hostname: &str,
    origin: TlsCertOrigin,
    not_before: i64,
    not_after: i64,
) -> i64 {
    store::insert_and_supersede(
        db,
        NewCertificate {
            hostname,
            requested_hostnames: None,
            state: TlsCertState::Active,
            origin,
            cert_pem: Some(&self_signed_pem(&[hostname])),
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
}

// spec: TLS#issuance
// spec: TLS#attempt-log
#[tokio::test(flavor = "multi_thread")]
async fn a_hostname_a_provider_covers_is_issued_for_over_dns_01() {
    let bed = Bed::new();
    bed.read_zones().await;
    bed.tick().await;

    assert_eq!(*bed.fake.asked.lock(), [(Strategy::Acme, HOST.to_owned())]);
    let attempts = bed.attempts();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].strategy, Some(Strategy::Acme));
    assert_eq!(attempts[0].triggered_by, AttemptTrigger::OnDemand);
    assert_eq!(attempts[0].outcome, AttemptOutcome::Success);

    bed.tick().await;
    assert_eq!(
        bed.attempts().len(),
        1,
        "it is certified, so nothing is due"
    );
}

// spec: CHAIN#strategy-admission
// spec: TLS#dns-providers
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_issued_until_the_provider_has_been_read() {
    let bed = Bed::new();
    bed.tick().await;
    assert!(bed.attempts().is_empty());
    assert!(matches!(
        bed.coordinator.issue_now(HOST).await,
        Err(CoordinatorError::Undetermined { .. })
    ));

    bed.read_zones().await;
    bed.tick().await;
    assert_eq!(bed.attempts().len(), 1);
}

// spec: TLS#dns-providers
#[tokio::test(flavor = "multi_thread")]
async fn the_zones_are_read_again_before_an_issuance_that_rests_on_them() {
    let bed = Bed::new();
    bed.read_zones().await;
    bed.fake.holds(Ok(&["example.org"]));
    bed.tick().await;
    assert!(
        bed.fake.asked.lock().is_empty(),
        "the zone went since it was last read, so there is nothing to answer a challenge with"
    );
    assert_eq!(bed.decision(HOST).strategies, [Strategy::Http01]);
}

// spec: TLS#dns-providers
#[tokio::test(start_paused = true)]
async fn a_read_that_fails_before_an_issuance_is_repeated_within_five_minutes() {
    let bed = Bed::new();
    let reads = || *bed.fake.zone_reads.lock();
    let reader = bed.coordinator.spawn_zone_reader(Arc::default());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(reads(), 1, "every provider is read as the runtime starts");

    bed.fake.holds(Err("access denied"));
    bed.coordinator.issue_now(HOST).await.unwrap();
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(reads(), 2, "a read that fails is not repeated at once");

    bed.coordinator.issue_now(HOST).await.unwrap();
    assert_eq!(reads(), 3);
    tokio::time::sleep(Duration::from_secs(180)).await;
    assert_eq!(
        reads(),
        4,
        "five minutes after the first failure, whatever has failed since"
    );
    reader.abort();
}

// spec: TLS#attempt-log
// spec: CHAIN#cycles
#[tokio::test(flavor = "multi_thread")]
async fn a_renewal_is_recorded_as_one_and_its_position_kept_until_it_succeeds() {
    let bed = Bed::new();
    bed.read_zones().await;
    let (from, until) = (now() - 65 * DAY, now() + 25 * DAY);
    let replaced = bed.cert(TlsCertOrigin::AcmeDns, from, until);
    bed.fake.failures.lock().push("the challenge timed out");
    bed.tick().await;

    assert_eq!(bed.attempts()[0].triggered_by, AttemptTrigger::Renewal);
    let row = bed.row().expect("the cycle's position is recorded");
    assert_eq!(row.identity.cert_id, Some(replaced));
    assert_eq!(row.strategy, Strategy::Acme);
    assert_eq!(row.since, state::renewal_point_for(Some(from), Some(until)));

    bed.db
        .call(|db| {
            db.conn
                .execute("UPDATE tls_cert_attempts SET finished_at = 1", [])
        })
        .unwrap();
    bed.tick().await;
    assert_eq!(bed.attempts()[0].outcome, AttemptOutcome::Success);
    bed.tick().await;
    assert_eq!(bed.row(), None, "the cycle it recorded is over");
}

// spec: CHAIN#cycles
// spec: TLS#renewal
#[tokio::test(flavor = "multi_thread")]
async fn the_start_recorded_ahead_of_a_cycle_follows_the_renewal_point_until_it_begins() {
    let bed = Bed::with(Fake::default(), true);
    bed.read_zones().await;
    let (from, until) = (now() - 30 * DAY, now() + 60 * DAY);
    let serving = bed.cert(TlsCertOrigin::AcmeDns, from, until);
    let identity = Identity {
        cert_id: Some(serving),
        not_after: Some(until),
    };
    let record = |since| {
        let row = Row {
            identity,
            strategy: Strategy::Canopy,
            since,
            open_order_since: Some(from),
            retry_not_before: None,
        };
        bed.db
            .call(move |db| store::put_chain_row(db, HOST, &row, None).unwrap());
    };
    let suggest = |start| {
        bed.db.call(move |db| {
            store::update_ari_window(db, serving, start, start + DAY, now(), now() + DAY).unwrap();
        });
    };
    let untouched_by_a_tick = async || {
        bed.db.call(|db| {
            db.conn
                .execute("UPDATE tls_chain_state SET updated_at = 1", [])
                .unwrap()
        });
        bed.tick().await;
        bed.db
            .call(|db| store::get_chain_row(db, HOST).unwrap().unwrap().updated_at)
            == 1
    };

    let (soon, later) = (now() + 600, now() + 40 * DAY);
    record(soon);
    suggest(later);
    bed.tick().await;
    let row = bed.row().unwrap();
    assert_eq!((row.identity, row.since), (identity, later));
    assert_eq!(row.open_order_since, Some(from), "the order stays open");
    assert!(untouched_by_a_tick().await);

    let begun = now() - 600;
    suggest(begun);
    bed.tick().await;
    let row = bed.row().unwrap();
    assert_eq!((row.strategy, row.since), (Strategy::Canopy, begun));
    assert_eq!(row.open_order_since, Some(from));

    suggest(later);
    assert!(
        untouched_by_a_tick().await,
        "a cycle that has begun is not moved with the renewal point"
    );
    assert_eq!(bed.row().unwrap().since, begun);
}

// spec: CHAIN#fall-through
#[tokio::test(flavor = "multi_thread")]
async fn a_cycle_goes_on_past_the_expiry_of_what_it_replaces_after_a_restart() {
    let bed = Bed::with(Fake::default(), true);
    bed.read_zones().await;
    // Canopy's share of the time before the expiry has run out.
    let (from, until) = (now() - 80 * DAY, now() + 10 * DAY);
    let replaced = bed.cert(TlsCertOrigin::Canopy, from, until);
    bed.fake.failures.lock().push("the challenge timed out");
    bed.tick().await;
    let row = bed.row().expect("the position is recorded");
    assert_eq!(row.strategy, Strategy::Acme);

    // The certificate runs out before anything replaces it.
    let expired = now() - DAY;
    bed.db.call(move |db| {
        db.conn
            .execute(
                "UPDATE tls_certificates SET not_after = ?1 WHERE id = ?2",
                [expired, replaced],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE tls_chain_state SET replacing_not_after = ?1",
                [expired],
            )
            .unwrap();
    });
    let Cycle::Running(running) = bed.restarted(true).decision(HOST).cycle else {
        panic!("a cycle is running");
    };
    assert_eq!(
        running.responsible,
        Strategy::Http01,
        "it stays with the strategy the cycle had reached by the expiry"
    );

    bed.db.call(|db| store::clear_chain_row(db, HOST)).unwrap();
    let Cycle::Running(running) = bed.restarted(true).decision(HOST).cycle else {
        panic!("a cycle is running");
    };
    assert_eq!(
        (running.responsible, running.identity),
        (Strategy::Canopy, Identity::NONE),
        "with no cycle started, it is a hostname with no certificate"
    );
}

// spec: TLS#after-failure-interval
// spec: FLT#certificate-faults
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_issuance_is_faulted_and_not_repeated_until_the_interval_ends() {
    let bed = Bed::new();
    bed.read_zones().await;
    bed.fake.failures.lock().push("the challenge timed out");
    bed.tick().await;
    bed.tick().await;

    assert_eq!(bed.attempts().len(), 1);
    let filed = bed.faults("cert_issue_failed");
    assert_eq!(filed.len(), 1);
    assert_eq!(filed[0].subject, HOST);
    assert!(filed[0].description.contains("the challenge timed out"));

    bed.db.call(|db| store::set_force_retry(db, HOST)).unwrap();
    bed.tick().await;
    let attempts = bed.attempts();
    assert_eq!(attempts.len(), 2, "an operator retry does not wait it out");
    assert_eq!(attempts[0].triggered_by, AttemptTrigger::Manual);
    assert!(
        bed.db.call(store::list_force_retries).unwrap().is_empty(),
        "the retry is consumed by the attempt it asked for"
    );
    assert!(bed.faults("cert_issue_failed").is_empty());
}

// spec: FLT#certificate-faults
// spec: FLT#filing-and-clearing
#[tokio::test(flavor = "multi_thread")]
async fn a_fault_for_a_failed_issuance_stands_while_another_runs() {
    let gate = Arc::new(Notify::new());
    let bed = Bed::with(
        Fake {
            gate: Some(Arc::clone(&gate)),
            ..Fake::default()
        },
        false,
    );
    bed.read_zones().await;
    bed.cert(TlsCertOrigin::AcmeDns, now() - DAY, now() + 89 * DAY);
    bed.fake.failures.lock().push("the challenge timed out");
    gate.notify_one();
    assert!(bed.coordinator.issue_now(HOST).await.is_err());
    let filed = bed.faults("cert_issue_failed");
    assert_eq!(filed.len(), 1);

    let again = tokio::spawn({
        let coordinator = Arc::clone(&bed.coordinator);
        async move { coordinator.issue_now(HOST).await }
    });
    while bed.fake.asked.lock().len() < 2 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(bed.attempts()[0].outcome, AttemptOutcome::Pending);
    bed.coordinator.forget_chain_state();
    bed.coordinator.drive();
    let standing = bed.faults("cert_issue_failed");
    assert_eq!(standing.len(), 1, "one that runs has issued nothing yet");
    assert_eq!(standing[0].id, filed[0].id);

    gate.notify_one();
    again.await.unwrap().unwrap();
    assert!(bed.faults("cert_issue_failed").is_empty());
}

// spec: TLS#attempt-log
// spec: FLT#certificate-faults
#[tokio::test(flavor = "multi_thread")]
async fn what_an_authority_answers_is_tidied_before_it_is_recorded() {
    let bed = Bed::new();
    bed.read_zones().await;
    let answer: &'static str = format!("no\nroot: \u{1b}[31m{}", "x".repeat(10_000)).leak();
    bed.fake.failures.lock().push(answer);
    let told = bed.coordinator.issue_now(HOST).await.err().unwrap();
    bed.fake.holds(Err(answer));
    bed.read_zones().await;

    for recorded in [
        told.to_string(),
        bed.attempts()[0].error.clone().unwrap(),
        bed.faults("cert_issue_failed")[0].description.clone(),
        bed.faults("dns_provider_unreadable")[0].description.clone(),
    ] {
        assert!(!recorded.contains(char::is_control), "{recorded:?}");
        assert!(recorded.contains("no root:"), "{recorded:?}");
        assert!(recorded.len() < 1000, "{}", recorded.len());
    }
}

// spec: FLT#certificate-faults
// spec: CHAIN#pinned-chains
#[tokio::test(flavor = "multi_thread")]
async fn a_hostname_pinned_to_acme_with_no_zone_is_faulted_until_one_covers_it() {
    let bed = Bed::new();
    bed.pin(Strategy::Acme);
    bed.fake.holds(Ok(&["example.org"]));
    bed.read_zones().await;
    bed.tick().await;
    let filed = bed.faults("cert_issue_failed");
    assert_eq!(filed.len(), 1);
    assert!(filed[0].description.contains("holds a zone covering it"));
    assert!(matches!(
        bed.coordinator.issue_now(HOST).await,
        Err(CoordinatorError::NoZone { .. })
    ));

    bed.fake.holds(Ok(&["example.com"]));
    bed.read_zones().await;
    bed.tick().await;
    assert!(bed.faults("cert_issue_failed").is_empty());
}

// spec: FLT#certificate-faults
// spec: FLT#filing-and-clearing
#[tokio::test(flavor = "multi_thread")]
async fn a_fault_for_want_of_a_zone_stands_while_an_earlier_certificate_serves() {
    let bed = Bed::new();
    bed.pin(Strategy::Acme);
    bed.cert(TlsCertOrigin::Manual, now() - DAY, now() + 89 * DAY);
    bed.fake.holds(Ok(&["example.org"]));
    bed.read_zones().await;
    bed.tick().await;
    let filed = bed.faults("cert_issue_failed");
    assert_eq!(filed.len(), 1);

    bed.tick().await;
    assert_eq!(bed.faults("cert_issue_failed")[0].id, filed[0].id);
}

// spec: FLT#certificate-faults
// spec: FLT#filing-and-clearing
#[tokio::test(flavor = "multi_thread")]
async fn a_fault_for_want_of_a_zone_stands_while_the_cover_is_undetermined() {
    for certified in [false, true] {
        let bed = Bed::new();
        bed.pin(Strategy::Acme);
        if certified {
            bed.cert(TlsCertOrigin::Manual, now() - DAY, now() + 89 * DAY);
        }
        bed.fake.holds(Ok(&["example.org"]));
        bed.read_zones().await;
        bed.tick().await;
        let filed = bed.faults("cert_issue_failed");
        assert_eq!(filed.len(), 1, "certified: {certified}");

        bed.db.call(|db| add_provider(db, "another secret"));
        assert_eq!(bed.decision(HOST).dns, DnsCover::Unread);
        bed.tick().await;
        let standing = bed.faults("cert_issue_failed");
        assert_eq!(standing.len(), 1, "certified: {certified}");
        assert_eq!(standing[0].id, filed[0].id);

        bed.fake.holds(Ok(&["example.com"]));
        bed.read_zones().await;
        bed.tick().await;
        assert!(
            bed.faults("cert_issue_failed").is_empty(),
            "certified: {certified}"
        );
    }
}

// spec: FLT#certificate-faults
#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_from_another_strategy_ends_the_fault_filed_before_it() {
    let later = |bed: &Bed| {
        bed.cert(TlsCertOrigin::Canopy, now() - DAY, now() + 89 * DAY);
        bed.db
            .call(|db| {
                db.conn.execute(
                    "UPDATE tls_certificates SET created_at = created_at + 60",
                    [],
                )
            })
            .unwrap();
    };

    let failed = Bed::new();
    failed.read_zones().await;
    failed.fake.failures.lock().push("the challenge timed out");
    failed.tick().await;
    assert_eq!(failed.faults("cert_issue_failed").len(), 1);
    later(&failed);
    failed.tick().await;
    assert!(failed.faults("cert_issue_failed").is_empty());

    let uncovered = Bed::new();
    uncovered.pin(Strategy::Acme);
    uncovered.fake.holds(Ok(&["example.org"]));
    uncovered.read_zones().await;
    uncovered.tick().await;
    uncovered.db.call(|db| {
        store::clear_policy(db, HOST).unwrap();
        add_provider(db, "another secret");
    });
    uncovered.tick().await;
    assert_eq!(uncovered.faults("cert_issue_failed").len(), 1);
    later(&uncovered);
    uncovered.tick().await;
    assert!(uncovered.faults("cert_issue_failed").is_empty());
}

// spec: FLT#certificate-faults
#[tokio::test(flavor = "multi_thread")]
async fn an_issuance_with_no_contact_email_is_faulted_until_the_hostname_needs_none() {
    let bed = Bed::new();
    bed.db.call(|db| store::set_contact_email(db, "")).unwrap();
    bed.read_zones().await;
    bed.tick().await;
    assert!(bed.attempts().is_empty());
    let filed = bed.faults("cert_issue_failed");
    assert_eq!(filed.len(), 1);
    assert!(filed[0].description.contains("contact email"));

    bed.pin(Strategy::Http01);
    bed.tick().await;
    assert!(bed.faults("cert_issue_failed").is_empty());
}

// spec: TLS#issuance
#[tokio::test(flavor = "multi_thread")]
async fn at_most_one_issuance_runs_for_a_hostname() {
    let gate = Arc::new(Notify::new());
    let bed = Bed::with(
        Fake {
            gate: Some(Arc::clone(&gate)),
            ..Fake::default()
        },
        false,
    );
    bed.read_zones().await;
    bed.coordinator.drive();
    while bed.fake.asked.lock().is_empty() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    bed.coordinator.forget_chain_state();
    bed.coordinator.drive();
    assert!(matches!(
        bed.coordinator.issue_now(HOST).await,
        Err(CoordinatorError::IssuanceRunning { .. })
    ));
    gate.notify_one();
    while bed.coordinator.in_flight.is_running(HOST) {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(bed.fake.asked.lock().len(), 1);
}

// spec: TLSM#operator-driven-issuance
#[tokio::test(flavor = "multi_thread")]
async fn an_operator_can_have_a_certificate_issued_before_it_is_due() {
    let bed = Bed::new();
    bed.read_zones().await;
    bed.cert(TlsCertOrigin::AcmeDns, now() - DAY, now() + 89 * DAY);
    bed.tick().await;
    assert!(bed.attempts().is_empty());

    bed.coordinator.issue_now(HOST).await.unwrap();
    assert_eq!(bed.attempts()[0].triggered_by, AttemptTrigger::Manual);

    bed.pin(Strategy::Http01);
    assert!(matches!(
        bed.coordinator.issue_now(HOST).await,
        Err(CoordinatorError::NotAStrategy { chain, .. }) if chain == [Strategy::Http01]
    ));
}

// spec: TLS#dns-providers
// spec: FLT#certificate-faults
#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_cannot_be_read_keeps_the_zones_last_read_and_is_faulted() {
    let bed = Bed::new();
    bed.read_zones().await;
    bed.fake.holds(Err("access denied"));
    bed.read_zones().await;
    bed.read_zones().await;

    let zones = |bed: &Bed| {
        bed.db
            .call(store::list_dns_providers)
            .unwrap()
            .remove(0)
            .zones
    };
    assert_eq!(zones(&bed), Some(vec!["example.com".to_owned()]));
    let filed = bed.faults("dns_provider_unreadable");
    assert_eq!(filed.len(), 1);
    assert_eq!(filed[0].subject, "p");
    assert!(filed[0].description.contains("access denied"));

    bed.fake.holds(Ok(&["example.com"]));
    bed.read_zones().await;
    assert!(bed.faults("dns_provider_unreadable").is_empty());

    bed.fake.holds(Err("access denied"));
    bed.read_zones().await;
    assert!(bed.db.call(|db| delete_provider(db, "p")).unwrap());
    assert!(
        bed.faults("dns_provider_unreadable").is_empty(),
        "a provider that is gone cannot be unreadable"
    );
}

// spec: TLS#tailscale-certificates
// spec: TLS#managed-hostname
#[tokio::test(flavor = "multi_thread")]
async fn a_tailnet_name_is_issued_for_by_tailscale() {
    let bed = Bed::new();
    bed.pin(Strategy::Internal);
    bed.db.call(|db| {
        let name = tailnet_ingress(db, "node", "node.tailnet.ts.net");
        attach_redirect(db, &name, AttachmentProtocol::Http);
    });
    bed.tick().await;
    assert_eq!(
        *bed.fake.asked.lock(),
        [(Strategy::Tailscale, "node.tailnet.ts.net".to_owned())]
    );
    assert_eq!(bed.attempts()[0].strategy, Some(Strategy::Tailscale));
}

// spec: CHAIN#proxy-strategies
#[tokio::test(flavor = "multi_thread")]
async fn the_proxy_is_told_which_hostnames_take_its_internal_ca() {
    let bed = Bed::new();
    bed.pin(Strategy::Internal);
    let directions = bed.coordinator.proxy_directions().unwrap();
    assert_eq!(directions.internal_ca, BTreeSet::from([HOST.to_owned()]));

    let unset = Coordinator::with_authorities(
        bed.db.clone(),
        Arc::new(Cipher::for_tests()),
        Arc::clone(&bed.fake) as _,
    );
    assert_eq!(
        unset.proxy_directions(),
        None,
        "not knowing is not having nothing to say"
    );
}
