//! Periodic sweep that files and clears `cert_expiring_soon` faults.
//!
//! The runtime cannot renew manual or CSR-derived certificates by itself (no
//! key and CA pairing it owns). To give operators warning before one expires,
//! the sweep walks the ingresses the runtime manages certificates for, an app's
//! or the site's, looks up the certificate covering each hostname, and files a
//! fault per ingress when it is within fourteen days of `not_after`.

use std::collections::BTreeMap;

use jiff::Timestamp;

use super::{
    TlsCertOrigin,
    state::{self, ManagedIngress},
};
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

/// Window before `not_after` where the runtime starts surfacing the
/// fault. Matches the spec's fourteen-day promise.
pub const EXPIRY_WINDOW_SECS: i64 = 14 * 24 * 60 * 60;

const FAULT_KIND: &str = "cert_expiring_soon";

/// Walk `managed`, which is every ingress the runtime manages a certificate
/// for, and reconcile `cert_expiring_soon` faults against it.
// spec: TLS#expiring-certificates
// spec: FLT#certificate-faults
pub fn sweep(db: &Db, managed: &[ManagedIngress]) -> rusqlite::Result<()> {
    // Only what is stored matters here: the sweep reads each hostname's
    // active certificate and files on its origin and expiry, and acts on no
    // chain decision.
    let snap = state::Snapshot::load(db, state::ChainEnv::none())?;
    let now = Timestamp::now().as_second();
    let mut desired = BTreeMap::new();
    for ingress in managed {
        if let Some(description) = expiring(&snap, &ingress.hostname, now) {
            let (app, resource, name) = ingress.fault_resource();
            desired.insert(
                FaultKey::new(&app, FAULT_KIND, name),
                (FaultMeta::resource(resource, name), description),
            );
        }
    }
    faults::sync_faults(db, &FaultScope::Kind(FAULT_KIND.to_owned()), &desired)?;
    Ok(())
}

/// What to say of the certificate selected for `hostname`, where it is one the
/// runtime cannot renew and it expires soon.
fn expiring(snap: &state::Snapshot, hostname: &str, now: i64) -> Option<String> {
    let st = state::compute_state(snap, hostname);
    let cert = st.active_cert?;
    // A certificate from the runtime's own chain is renewed by it, and a chain
    // that cannot replace one is reported by its own fault; the operator has
    // nothing to upload.
    let origin = match cert.origin {
        TlsCertOrigin::Manual => "manual",
        TlsCertOrigin::Csr => "csr",
        TlsCertOrigin::AcmeDns | TlsCertOrigin::Tailscale | TlsCertOrigin::Canopy => return None,
    };
    let not_after = cert.not_after?;
    if not_after - now > EXPIRY_WINDOW_SECS {
        return None;
    }
    // spec: TLS#certificate-signing-requests
    Some(format!(
        "certificate {} for {hostname} (origin: {origin}) expires at unix={not_after}; \
         the runtime cannot renew it by itself: renew it with \
         `seedling-ctl tls certs csr renew {}` or upload a replacement",
        cert.id, cert.id
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{
        secrets::Cipher,
        tls::{
            KeyType, TlsCertState,
            state::Declarer,
            store::{self, CertMetadata},
        },
    };
    use seedling_protocol::names::{AppName, SiteIngressName};

    fn fresh_db() -> (Db, Cipher) {
        let db = Db::open_in_memory().unwrap();
        (db, Cipher::for_tests())
    }

    fn insert_cert(db: &Db, hostname: &str, origin: TlsCertOrigin, not_after: i64) -> i64 {
        store::insert_certificate(
            db,
            store::NewCertificate {
                hostname,
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin,
                cert_pem: Some(&self_signed_cert_pem(hostname)),
                csr_pem: None,
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata {
                    issuer: Some("test".to_owned()),
                    not_before: Some(not_after - 90 * 86400),
                    not_after: Some(not_after),
                    serial: Some("01".to_owned()),
                    self_signed: true,
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap()
    }

    fn self_signed_cert_pem(host: &str) -> String {
        super::super::test_support::self_signed_pem(&[host])
    }

    fn target(app: &str, hostname: &str) -> ManagedIngress {
        ManagedIngress {
            declarer: Declarer::Ingress {
                app: AppName::new(app).unwrap(),
                name: format!("{app}-ingress"),
            },
            hostname: hostname.to_owned(),
        }
    }

    fn active_count(db: &Db, kind: &str) -> usize {
        faults::list_active_faults(db, None)
            .unwrap()
            .into_iter()
            .filter(|f| f.kind == kind)
            .count()
    }

    // spec: TLS#expiring-certificates
    // spec: TLS#certificate-signing-requests
    #[test]
    fn files_fault_for_manual_cert_within_window() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        // 7 days remaining → within 14-day window.
        let id = insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 7 * 86400,
        );

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 1);
        let fault = faults::list_active_faults(&db, None).unwrap().remove(0);
        assert!(
            fault
                .description
                .contains(&format!("certificate {id} for foo.example.com")),
            "{}",
            fault.description
        );
        assert!(
            fault
                .description
                .contains(&format!("seedling-ctl tls certs csr renew {id}")),
            "{}",
            fault.description
        );
    }

    #[test]
    fn no_fault_for_manual_cert_outside_window() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        // 30 days remaining → outside the window.
        insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 30 * 86400,
        );

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 0);
    }

    #[test]
    fn no_fault_for_acme_dns_origin() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(&db, "foo.example.com", TlsCertOrigin::AcmeDns, now + 86400);

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 0);
    }

    // spec: TLS#expiring-certificates
    #[test]
    fn no_fault_for_canopy_origin() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(&db, "foo.example.com", TlsCertOrigin::Canopy, now + 86400);

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(
            active_count(&db, FAULT_KIND),
            0,
            "renewal is the chain's job, and a chain that cannot replace one has its own fault"
        );
    }

    #[test]
    fn clears_fault_when_cert_no_longer_expiring() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 7 * 86400,
        );
        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 1);

        // Replace with a long-lived cert; the new active row is the one
        // resolution picks up. Old one stays active in DB until it's
        // explicitly superseded — for this test, just bump it to
        // superseded so the SAN-aware lookup finds the fresh one.
        let _new_id = insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 90 * 86400,
        );
        // Mark older cert as superseded so the resolver picks the new one.
        let mut stmt = db
            .conn
            .prepare("UPDATE tls_certificates SET state = 'superseded' WHERE id = ?1")
            .unwrap();
        stmt.execute([1i64]).unwrap();

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 0);
    }

    #[test]
    fn clears_fault_when_ingress_no_longer_references_hostname() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 7 * 86400,
        );
        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 1);

        // Same target list with no entries: fault should clear.
        sweep(&db, &[]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 0);
    }

    #[test]
    fn idempotent_does_not_duplicate_filed_faults() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 7 * 86400,
        );
        let t = target("alpha", "foo.example.com");

        sweep(&db, std::slice::from_ref(&t)).unwrap();
        sweep(&db, std::slice::from_ref(&t)).unwrap();
        sweep(&db, std::slice::from_ref(&t)).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 1);
    }

    // spec: TLS#expiring-certificates
    // spec: FLT#certificate-faults
    #[test]
    fn a_site_ingresses_fault_is_the_systems() {
        let (db, _) = fresh_db();
        let now = Timestamp::now().as_second();
        insert_cert(
            &db,
            "foo.example.com",
            TlsCertOrigin::Manual,
            now + 7 * 86400,
        );
        let site = ManagedIngress {
            declarer: Declarer::SiteIngress(SiteIngressName::new("front").unwrap()),
            hostname: "foo.example.com".to_owned(),
        };

        sweep(&db, &[target("alpha", "foo.example.com"), site]).unwrap();
        let mut filed: Vec<_> = faults::list_active_faults(&db, None)
            .unwrap()
            .into_iter()
            .map(|f| (f.app.to_string(), f.resource_type.unwrap(), f.subject))
            .collect();
        filed.sort();
        assert_eq!(
            filed,
            [
                ("_system".into(), "site_ingress".into(), "front".into()),
                ("alpha".into(), "ingress".into(), "alpha-ingress".into()),
            ]
        );

        sweep(&db, &[target("alpha", "foo.example.com")]).unwrap();
        assert_eq!(active_count(&db, FAULT_KIND), 1);
    }
}
