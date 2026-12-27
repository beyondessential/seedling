use rcgen::{
    CertificateParams, CertificateSigningRequestParams, DistinguishedName, DnType, Issuer, KeyPair,
    PKCS_ECDSA_P256_SHA256,
};
use serde_json::json;

use crate::{
    oi::test_support::TestOi,
    runtime::tls::{chain, store},
};

fn self_signed(host: &str) -> (String, String) {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("keypair");
    let mut params = CertificateParams::new(vec![host.to_owned()]).expect("params");
    params.distinguished_name = DistinguishedName::new();
    let cert = params.self_signed(&key).expect("self-sign");
    (cert.pem(), key.serialize_pem())
}

fn upsert_route53(oi: &TestOi, name: &str) {
    oi.call(
        "/tls/dns-providers/upsert",
        json!({
            "name": name,
            "kind": "route53",
            "config": {
                "access_key_id": "AKIA-TEST",
                "secret_access_key": "secret",
                "region": "us-east-1",
            },
        }),
    )
    .expect("provider upsert succeeds");
}

// spec: TLSM#settings
#[test]
fn settings_get_set_roundtrip() {
    let oi = TestOi::new();
    let initial = oi.call("/tls/settings/get", json!({})).unwrap();
    assert_eq!(initial["contact_email"], "");
    assert_eq!(initial["cert_profile"], json!(null));

    oi.call(
        "/tls/settings/set",
        json!({ "contact_email": "ops@example.com", "cert_profile": "shortlived" }),
    )
    .unwrap();
    let settings = oi.call("/tls/settings/get", json!({})).unwrap();
    assert_eq!(settings["contact_email"], "ops@example.com");
    assert_eq!(settings["cert_profile"], "shortlived");

    // Omitted fields are left unchanged; an explicit null clears the profile.
    oi.call("/tls/settings/set", json!({ "cert_profile": null }))
        .unwrap();
    let settings = oi.call("/tls/settings/get", json!({})).unwrap();
    assert_eq!(settings["contact_email"], "ops@example.com");
    assert_eq!(settings["cert_profile"], json!(null));
}

// spec: TLSM#settings
#[test]
fn settings_refuse_a_contact_email_that_is_not_one_and_read_an_empty_profile_as_none() {
    let oi = TestOi::new();
    for bad in ["no-at-sign", "@example.com", "ops@", "a@b@c.example", "@"] {
        let (code, _) = oi
            .call("/tls/settings/set", json!({ "contact_email": bad }))
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "{bad}");
    }
    assert_eq!(
        oi.call("/tls/settings/get", json!({})).unwrap()["contact_email"],
        "",
        "a refused email leaves the setting alone"
    );

    // An invalid email refuses the whole request, profile included.
    let (code, _) = oi
        .call(
            "/tls/settings/set",
            json!({ "contact_email": "bad", "cert_profile": "shortlived" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert_eq!(
        oi.call("/tls/settings/get", json!({})).unwrap()["cert_profile"],
        json!(null)
    );

    oi.call(
        "/tls/settings/set",
        json!({ "contact_email": "ops@example.com", "cert_profile": "shortlived" }),
    )
    .unwrap();
    oi.call("/tls/settings/set", json!({ "contact_email": "" }))
        .unwrap();
    oi.call("/tls/settings/set", json!({ "cert_profile": "" }))
        .unwrap();
    let settings = oi.call("/tls/settings/get", json!({})).unwrap();
    assert_eq!(settings["contact_email"], "");
    assert_eq!(settings["cert_profile"], json!(null));
}

// spec: TLSM#dns-providers
#[test]
fn dns_provider_upsert_list_delete_roundtrip() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/tls/dns-providers/list", json!({})).unwrap()["providers"],
        json!([])
    );

    for region in ["us-east-1", "eu-west-1"] {
        let outcome = oi
            .call(
                "/tls/dns-providers/upsert",
                json!({ "name": "aws-prod", "kind": "route53", "config": { "access_key_id": "AKIA-TEST", "secret_access_key": "secret", "region": region } }),
            )
            .unwrap();
        assert_eq!(outcome, json!({ "ok": true }));
        assert_eq!(
            oi.call("/tls/policies/list", json!({})).unwrap()["policies"],
            json!([]),
            "adding a provider pins nothing"
        );
    }

    let listed = oi.call("/tls/dns-providers/list", json!({})).unwrap();
    let providers = listed["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["name"], "aws-prod");
    assert_eq!(providers[0]["kind"], "route53");
    assert!(
        providers[0].get("config").is_none(),
        "credentials must not be listed: {providers:?}"
    );

    let (code, _) = oi
        .call(
            "/tls/dns-providers/upsert",
            json!({ "name": "bad", "kind": "cloudflare-nope", "config": {} }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let (code, _) = oi
        .call(
            "/tls/dns-providers/upsert",
            json!({ "name": "  ", "kind": "route53", "config": {} }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    // spec: TLSM#dns-providers
    for config in [
        json!({ "region": "us-east-1" }),
        json!({ "access_key_id": "AKIA", "secret_access_key": 7 }),
        json!({ "access_key_id": "AKIA", "secret_access_key": "s", "region": true }),
        json!({ "access_key_id": "AKIA", "secret_access_key": "s", "zone": "x" }),
        json!("not an object"),
    ] {
        let (code, _) = oi
            .call(
                "/tls/dns-providers/upsert",
                json!({ "name": "shapes", "kind": "route53", "config": config }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "{config}");
    }

    assert_eq!(
        oi.call("/tls/dns-providers/delete", json!({ "name": "aws-prod" }))
            .unwrap()["ok"],
        true
    );
    let (code, _) = oi
        .call("/tls/dns-providers/delete", json!({ "name": "aws-prod" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TLSM#policies
#[test]
fn policy_set_list_clear_roundtrip() {
    let oi = TestOi::new();
    upsert_route53(&oi, "aws-prod");

    let set = oi
        .call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": "acme", "dns_provider": "aws-prod" }),
        )
        .unwrap();
    assert_eq!(set["ok"], true);

    let listed = oi.call("/tls/policies/list", json!({})).unwrap();
    let policies = listed["policies"].as_array().unwrap();
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0]["hostname"], "*.example.com");
    assert_eq!(policies[0]["strategy"], "acme");
    assert_eq!(policies[0]["dns_provider"], "aws-prod");

    // The provider is now referenced; deleting it is refused.
    let (code, msg) = oi
        .call("/tls/dns-providers/delete", json!({ "name": "aws-prod" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("referenced"), "{msg}");

    assert_eq!(
        oi.call(
            "/tls/policies/clear",
            json!({ "hostname": "*.example.com" })
        )
        .unwrap()["ok"],
        true
    );
    let (code, _) = oi
        .call(
            "/tls/policies/clear",
            json!({ "hostname": "*.example.com" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    // With the policy gone the provider can be removed.
    assert_eq!(
        oi.call("/tls/dns-providers/delete", json!({ "name": "aws-prod" }))
            .unwrap()["ok"],
        true
    );
}

/// Sign a certificate over the public key inside `csr_pem`, carrying exactly
/// `sans`.
///
/// Stands in for a CA that signs a name set of its own choosing rather than
/// the one the CSR asked for — the case the runtime cannot control and must
/// not mistake for the requested name. The CSR's private key never leaves the
/// runtime, so the test signs over its public key just as a real CA does.
fn ca_signed_for_csr(
    csr_pem: &str,
    sans: &[&str],
    tweak: impl FnOnce(&mut CertificateParams),
) -> String {
    let csr = CertificateSigningRequestParams::from_pem(csr_pem).expect("parse csr");

    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("ca keypair");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca_params.distinguished_name = DistinguishedName::new();
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "Test CA");
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let issuer = Issuer::new(ca_params, ca_key);

    let mut leaf = CertificateParams::new(sans.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
        .expect("leaf params");
    leaf.distinguished_name = DistinguishedName::new();
    tweak(&mut leaf);
    leaf.signed_by(&csr.public_key, &issuer)
        .expect("ca signs csr")
        .pem()
}

/// Begin a CSR for `hostname`, returning its row id and CSR PEM.
fn begin_csr(oi: &TestOi, hostname: &str) -> (i64, String) {
    begin_csr_for(oi, &[hostname])
}

/// Begin a CSR for `hostnames`, returning its row id and CSR PEM.
fn begin_csr_for(oi: &TestOi, hostnames: &[&str]) -> (i64, String) {
    let begun = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "hostnames": hostnames }),
        )
        .expect("csr begin succeeds");
    (
        begun["id"].as_i64().unwrap(),
        begun["csr_pem"].as_str().unwrap().to_owned(),
    )
}

/// The listing's entry for row `id`. A missing row panics at the caller, so the
/// failing line shows which certificate was looked for.
#[track_caller]
fn cert_row(oi: &TestOi, id: i64) -> serde_json::Value {
    let listed = oi.call("/tls/certificates/list", json!({})).unwrap();
    listed["certificates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(id))
        .expect("the certificate is in the listing")
        .clone()
}

fn warnings(response: &serde_json::Value) -> Vec<String> {
    response["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_owned())
        .collect()
}

// spec: TLSM#certificates
#[test]
fn a_manual_upload_records_the_algorithm_of_the_uploaded_key() {
    let oi = TestOi::new();
    for (alg, expected) in [
        (&rcgen::PKCS_ECDSA_P256_SHA256, "ecdsa_p256"),
        (&rcgen::PKCS_ECDSA_P384_SHA384, "ecdsa_p384"),
        (&rcgen::PKCS_ECDSA_P521_SHA512, "ecdsa_p521"),
        (&rcgen::PKCS_ED25519, "ed25519"),
        (&rcgen::PKCS_RSA_SHA256, "rsa"),
    ] {
        let key = KeyPair::generate_for(alg).expect("keypair");
        let host = format!("{expected}.example.com").replace('_', "-");
        let mut params = CertificateParams::new(vec![host]).expect("params");
        params.distinguished_name = DistinguishedName::new();
        let cert = params.self_signed(&key).expect("self-sign");
        let uploaded = oi
            .call(
                "/tls/certificates/upload-manual",
                json!({ "cert_pem": cert.pem(), "key_pem": key.serialize_pem() }),
            )
            .unwrap_or_else(|e| panic!("{expected} upload: {e:?}"));
        let row = cert_row(&oi, uploaded["id"].as_i64().unwrap());
        assert_eq!(row["key_type"], expected);
    }
}

// spec: TLSM#certificate-signing-requests
// spec: TLSM#certificates
// spec: TLS#coverage
// spec: TLS#certificate-signing-requests
#[test]
fn csr_upload_binds_to_the_issued_san_and_spares_the_requested_hostname() {
    let oi = TestOi::new();

    // A certificate is already serving www.example.com.
    let (incumbent_pem, incumbent_key) = self_signed("www.example.com");
    let incumbent = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": incumbent_pem, "key_pem": incumbent_key }),
        )
        .unwrap();
    let incumbent_id = incumbent["id"].as_i64().unwrap();

    // An operator begins a CSR for the same hostname, and the CA signs for a
    // different name entirely.
    let (csr_id, csr_pem) = begin_csr(&oi, "www.example.com");
    let signed = ca_signed_for_csr(&csr_pem, &["example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": csr_id, "cert_pem": signed }),
        )
        .expect("a certificate for the CSR's key is accepted");

    // Accepted, but bound to what it carries rather than what was asked for.
    assert_eq!(uploaded["primary_san"], "example.com");
    assert_eq!(uploaded["san_dns_names"], json!(["example.com"]));
    assert!(
        warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "{uploaded}"
    );

    let row = cert_row(&oi, csr_id);
    assert_eq!(row["state"], "active");
    assert_eq!(row["hostname"], "example.com");
    assert_eq!(row["requested_hostnames"], json!(["www.example.com"]));
    assert_eq!(row["requested_not_covered"], json!(["www.example.com"]));

    // The certificate that does cover www.example.com is untouched: a cert
    // that does not cover a hostname must not retire the one that does.
    let incumbent_row = cert_row(&oi, incumbent_id);
    assert_eq!(incumbent_row["state"], "active");
    assert_eq!(incumbent_row["hostname"], "www.example.com");
    assert_eq!(incumbent_row["requested_hostnames"], json!(null));
    assert_eq!(incumbent_row["requested_not_covered"], json!(null));
}

/// One CSR for several names, and a CA that signs only some of them: the
/// certificate is stored for what it covers, and the missed names are said.
// spec: TLSM#certificate-signing-requests
// spec: TLSM#certificates
// spec: TLS#certificate-signing-requests
#[test]
fn a_csr_requests_every_name_and_reports_each_one_missed() {
    let oi = TestOi::new();

    // A repeat in another case is requested once.
    let (id, csr_pem) = begin_csr_for(
        &oi,
        &[
            "www.example.com",
            "api.example.com",
            "example.com",
            "WWW.example.com",
        ],
    );
    let csr = CertificateSigningRequestParams::from_pem(&csr_pem).expect("parse csr");
    assert_eq!(csr.params.subject_alt_names.len(), 3, "{csr_pem}");

    let row = cert_row(&oi, id);
    assert_eq!(row["hostname"], "www.example.com");
    assert_eq!(
        row["requested_hostnames"],
        json!(["www.example.com", "api.example.com", "example.com"])
    );
    assert_eq!(row["requested_not_covered"], json!(null));

    let signed = ca_signed_for_csr(&csr_pem, &["www.example.com", "example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": signed }),
        )
        .unwrap();
    assert!(
        warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "{uploaded}"
    );
    assert_eq!(
        uploaded["requested_not_covered"],
        json!(["api.example.com"])
    );
    assert_eq!(
        cert_row(&oi, id)["requested_not_covered"],
        json!(["api.example.com"])
    );

    // A certificate covering them all meets the request.
    let (id, csr_pem) = begin_csr_for(&oi, &["www.example.com", "api.example.com"]);
    let signed = ca_signed_for_csr(&csr_pem, &["*.example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": signed }),
        )
        .unwrap();
    assert!(
        !warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "{uploaded}"
    );
    assert_eq!(uploaded["requested_not_covered"], json!([]));
    assert_eq!(cert_row(&oi, id)["requested_not_covered"], json!([]));
}

// spec: TLS#coverage
#[test]
fn csr_upload_accepts_a_wildcard_that_covers_the_request() {
    let oi = TestOi::new();

    let (id, csr_pem) = begin_csr(&oi, "foo.example.com");
    let signed = ca_signed_for_csr(&csr_pem, &["*.example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": signed }),
        )
        .unwrap();

    assert_eq!(uploaded["primary_san"], "*.example.com");
    assert!(
        !warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "a wildcard covering the requested name meets the request: {uploaded}"
    );
    assert_eq!(cert_row(&oi, id)["hostname"], "*.example.com");
}

// spec: TLS#operator-supplied-certificates
#[test]
fn csr_upload_takes_the_leaf_from_the_certificate_the_stored_key_matches() {
    let oi = TestOi::new();

    let (id, csr_pem) = begin_csr(&oi, "foo.example.com");
    let signed = ca_signed_for_csr(&csr_pem, &["foo.example.com"], |_| {});
    let unrelated = crate::runtime::tls::test_support::self_signed_pem(&["ca.example.net"]);
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": format!("{unrelated}{signed}") }),
        )
        .unwrap();

    assert_eq!(uploaded["primary_san"], "foo.example.com");
    assert_eq!(cert_row(&oi, id)["hostname"], "foo.example.com");
}

// spec: TLS#coverage
#[test]
fn csr_upload_warns_when_a_wildcard_is_one_label_short() {
    let oi = TestOi::new();

    // A wildcard covers exactly one extra left-most label, so *.example.com
    // does not reach a.b.example.com.
    let (id, csr_pem) = begin_csr(&oi, "a.b.example.com");
    let signed = ca_signed_for_csr(&csr_pem, &["*.example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": signed }),
        )
        .unwrap();

    assert!(
        warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "{uploaded}"
    );
}

// spec: TLS#coverage
#[test]
fn csr_upload_supersedes_only_under_its_own_primary_san() {
    let oi = TestOi::new();

    let (old_pem, old_key) = self_signed("app.example.com");
    let old_id = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": old_pem, "key_pem": old_key }),
        )
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    let (new_id, csr_pem) = begin_csr(&oi, "app.example.com");
    let signed = ca_signed_for_csr(&csr_pem, &["app.example.com"], |_| {});
    let uploaded = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": new_id, "cert_pem": signed }),
        )
        .unwrap();

    assert!(
        !warnings(&uploaded).contains(&"request_not_covered".to_owned()),
        "{uploaded}"
    );
    assert_eq!(cert_row(&oi, old_id)["state"], "superseded");
    assert_eq!(cert_row(&oi, new_id)["state"], "active");
}

// spec: TLSM#certificate-signing-requests
#[test]
fn csr_upload_rejections_leave_the_row_and_the_incumbent_untouched() {
    let oi = TestOi::new();

    let (incumbent_pem, incumbent_key) = self_signed("www.example.com");
    let incumbent_id = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": incumbent_pem, "key_pem": incumbent_key }),
        )
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    let (id, csr_pem) = begin_csr(&oi, "www.example.com");

    // A certificate for somebody else's key.
    let (other_pem, _) = self_signed("www.example.com");
    let (code, _) = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": other_pem }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    // A certificate for the right key that has already expired.
    let expired = ca_signed_for_csr(&csr_pem, &["www.example.com"], |p| {
        p.not_before = time::OffsetDateTime::from_unix_timestamp(1).unwrap();
        p.not_after = time::OffsetDateTime::from_unix_timestamp(2).unwrap();
    });
    let (code, _) = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": expired }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    // Both the pending row and the serving certificate are as they were, so a
    // failed upload costs the operator nothing.
    let row = cert_row(&oi, id);
    assert_eq!(row["state"], "csr_pending");
    assert_eq!(row["requested_hostnames"], json!(["www.example.com"]));
    oi.call("/tls/certificates/csr/get", json!({ "id": id }))
        .expect("the CSR is still retrievable");
    assert_eq!(cert_row(&oi, incumbent_id)["state"], "active");
}

// spec: TLSM#certificates
#[test]
fn manual_certificate_upload_list_delete_roundtrip() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/tls/certificates/list", json!({})).unwrap()["certificates"],
        json!([])
    );

    let (cert_pem, key_pem) = self_signed("foo.example.com");
    let uploaded = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": cert_pem, "key_pem": key_pem, "note": "hand-issued" }),
        )
        .unwrap();
    assert_eq!(uploaded["primary_san"], "foo.example.com");
    assert!(
        uploaded["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("self_signed")),
        "{uploaded}"
    );
    let id = uploaded["id"].as_i64().unwrap();

    let listed = oi.call("/tls/certificates/list", json!({})).unwrap();
    let certs = listed["certificates"].as_array().unwrap();
    assert_eq!(certs.len(), 1);
    assert_eq!(certs[0]["id"], id);
    assert_eq!(certs[0]["hostname"], "foo.example.com");
    assert_eq!(certs[0]["state"], "active");
    assert_eq!(certs[0]["origin"], "manual");
    assert_eq!(certs[0]["self_signed"], true);
    assert_eq!(certs[0]["note"], "hand-issued");

    assert_eq!(
        oi.call("/tls/certificates/delete", json!({ "id": id }))
            .unwrap()["ok"],
        true
    );
    let (code, _) = oi
        .call("/tls/certificates/delete", json!({ "id": id }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TLSM#certificates
#[test]
fn manual_certificate_upload_rejects_bad_input() {
    let oi = TestOi::new();

    let (code, _) = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": "not a pem", "key_pem": "also not a pem" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    // Key that does not match the certificate's public key.
    let (cert_pem, _) = self_signed("foo.example.com");
    let (_, other_key) = self_signed("bar.example.com");
    let (code, _) = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": cert_pem, "key_pem": other_key }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert_eq!(
        oi.call("/tls/certificates/list", json!({})).unwrap()["certificates"],
        json!([])
    );
}

// spec: TLSM#certificate-signing-requests
#[test]
fn csr_begin_get_cancel_roundtrip() {
    let oi = TestOi::new();

    let begun = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "hostnames": ["csr.example.com"] }),
        )
        .unwrap();
    let id = begun["id"].as_i64().unwrap();
    let csr_pem = begun["csr_pem"].as_str().unwrap();
    assert!(csr_pem.contains("BEGIN CERTIFICATE REQUEST"), "{csr_pem}");

    let fetched = oi
        .call("/tls/certificates/csr/get", json!({ "id": id }))
        .unwrap();
    assert_eq!(fetched["csr_pem"], csr_pem);

    let listed = oi.call("/tls/certificates/list", json!({})).unwrap();
    let certs = listed["certificates"].as_array().unwrap();
    assert_eq!(certs[0]["state"], "csr_pending");
    assert_eq!(certs[0]["origin"], "csr");

    assert_eq!(
        oi.call("/tls/certificates/csr/cancel", json!({ "id": id }))
            .unwrap()["ok"],
        true
    );
    let (code, _) = oi
        .call("/tls/certificates/csr/get", json!({ "id": id }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

/// A CSR's key is ECDSA P-384 unless P-256 is asked for, and no other kind is
/// generated.
// spec: TLSM#certificate-signing-requests
#[test]
fn a_csr_key_is_p384_unless_p256_is_asked_for() {
    let oi = TestOi::new();

    for (requested, expected, alg) in [
        (None, "ecdsa_p384", &rcgen::PKCS_ECDSA_P384_SHA384),
        (
            Some("ecdsa_p384"),
            "ecdsa_p384",
            &rcgen::PKCS_ECDSA_P384_SHA384,
        ),
        (
            Some("ecdsa_p256"),
            "ecdsa_p256",
            &rcgen::PKCS_ECDSA_P256_SHA256,
        ),
    ] {
        let mut params = json!({ "hostnames": ["csr.example.com"] });
        if let Some(requested) = requested {
            params["key_type"] = json!(requested);
        }
        let begun = oi.call("/tls/certificates/csr/begin", params).unwrap();
        let id = begun["id"].as_i64().unwrap();
        assert_eq!(cert_row(&oi, id)["key_type"], expected, "{requested:?}");
        let csr = CertificateSigningRequestParams::from_pem(begun["csr_pem"].as_str().unwrap())
            .expect("parse csr");
        assert!(
            csr.public_key.algorithm() == alg,
            "{requested:?}: {:?}",
            csr.public_key.algorithm()
        );
        oi.call("/tls/certificates/csr/cancel", json!({ "id": id }))
            .unwrap();
    }

    for refused in ["ecdsa_p521", "ed25519", "rsa"] {
        let (code, msg) = oi
            .call(
                "/tls/certificates/csr/begin",
                json!({ "hostnames": ["csr.example.com"], "key_type": refused }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "{refused}");
        assert!(msg.contains(refused), "{msg}");
    }
}

/// A wildcard is a name a CA will sign, so a CSR may request one — alongside
/// exact names in the same request.
// spec: TLSM#certificate-signing-requests
#[test]
fn a_csr_may_request_a_wildcard() {
    let oi = TestOi::new();

    let (id, csr_pem) = begin_csr_for(&oi, &["*.example.com", "example.com"]);
    let csr = CertificateSigningRequestParams::from_pem(&csr_pem).expect("parse csr");
    let sans: Vec<String> = csr
        .params
        .subject_alt_names
        .iter()
        .map(|san| match san {
            rcgen::SanType::DnsName(name) => name.as_str().to_owned(),
            other => panic!("unexpected SAN {other:?}"),
        })
        .collect();
    assert_eq!(sans, ["*.example.com", "example.com"]);
    assert_eq!(
        cert_row(&oi, id)["requested_hostnames"],
        json!(["*.example.com", "example.com"])
    );

    // A bare `*` names no suffix to issue under, so it is refused.
    for hostnames in [json!(["*"]), json!(["*."]), json!(["*.*.example.com"])] {
        let (code, _) = oi
            .call(
                "/tls/certificates/csr/begin",
                json!({ "hostnames": hostnames }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "{hostnames}");
    }
}

/// The DNS names a CSR requests, in the order it carries them.
fn csr_sans(csr_pem: &str) -> Vec<String> {
    let csr = CertificateSigningRequestParams::from_pem(csr_pem).expect("parse csr");
    csr.params
        .subject_alt_names
        .iter()
        .map(|san| match san {
            rcgen::SanType::DnsName(name) => name.as_str().to_owned(),
            other => panic!("unexpected SAN {other:?}"),
        })
        .collect()
}

/// Begin a CSR for `requested`, have the CA sign `issued` for it, and upload
/// the result, returning the active row's id.
fn csr_certificate(oi: &TestOi, requested: &[&str], issued: &[&str]) -> i64 {
    let (id, csr_pem) = begin_csr_for(oi, requested);
    oi.call(
        "/tls/certificates/csr/upload-cert",
        json!({ "id": id, "cert_pem": ca_signed_for_csr(&csr_pem, issued, |_| {}) }),
    )
    .expect("csr upload succeeds");
    id
}

/// A CSR the CA widened is renewed for what it issued, and the renewal retires
/// it even though the CA labelled the two differently.
// spec: TLSM#certificate-signing-requests
// spec: TLSM#certificates
// spec: TLS#certificate-signing-requests
// spec: TLS#supersession
#[test]
fn a_renewal_requests_what_the_ca_issued_and_retires_what_it_renews() {
    let oi = TestOi::new();
    let old_id = csr_certificate(&oi, &["a.doma.in"], &["*.doma.in"]);
    assert_eq!(cert_row(&oi, old_id)["san_dns_names"], json!(["*.doma.in"]));

    let begun = oi
        .call("/tls/certificates/csr/begin", json!({ "renews": old_id }))
        .expect("an active CSR certificate is renewable");
    let renewal_id = begun["id"].as_i64().unwrap();
    assert_eq!(csr_sans(begun["csr_pem"].as_str().unwrap()), ["*.doma.in"]);

    let renewal = cert_row(&oi, renewal_id);
    assert_eq!(renewal["state"], "csr_pending");
    assert_eq!(renewal["renews"], json!(old_id));
    assert_eq!(renewal["requested_hostnames"], json!(["*.doma.in"]));
    assert_eq!(renewal["san_dns_names"], json!(null));
    assert_eq!(cert_row(&oi, old_id)["pending_renewal"], json!(renewal_id));

    // The CA puts the apex first this time, so the renewal's label is not the
    // old certificate's.
    let csr_pem = begun["csr_pem"].as_str().unwrap();
    oi.call(
        "/tls/certificates/csr/upload-cert",
        json!({
            "id": renewal_id,
            "cert_pem": ca_signed_for_csr(csr_pem, &["doma.in", "*.doma.in"], |_| {}),
        }),
    )
    .expect("renewal upload succeeds");

    let renewed = cert_row(&oi, renewal_id);
    assert_eq!(renewed["state"], "active");
    assert_eq!(renewed["hostname"], "doma.in");
    let old = cert_row(&oi, old_id);
    assert_eq!(old["hostname"], "*.doma.in");
    assert_eq!(old["state"], "superseded");
    assert_eq!(old["pending_renewal"], json!(null));
}

/// A manual upload is renewed the same way, and names the operator gives
/// replace the seeded set.
// spec: TLSM#certificate-signing-requests
// spec: TLS#certificate-signing-requests
#[test]
fn a_manual_certificate_is_renewed_for_the_names_given() {
    let oi = TestOi::new();
    let (pem, key) = self_signed("shop.example.com");
    let manual_id = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": pem, "key_pem": key }),
        )
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    let begun = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "renews": manual_id, "hostnames": ["shop.example.com", "www.shop.example.com"] }),
        )
        .expect("an active manual certificate is renewable");
    assert_eq!(
        csr_sans(begun["csr_pem"].as_str().unwrap()),
        ["shop.example.com", "www.shop.example.com"]
    );
    assert_eq!(
        cert_row(&oi, begun["id"].as_i64().unwrap())["renews"],
        json!(manual_id)
    );
}

// spec: TLSM#certificate-signing-requests
// spec: TLS#certificate-signing-requests
#[test]
fn a_renewal_is_refused_for_what_cannot_be_renewed() {
    let oi = TestOi::new();

    let (code, _) = oi
        .call("/tls/certificates/csr/begin", json!({}))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let (code, _) = oi
        .call("/tls/certificates/csr/begin", json!({ "renews": 999 }))
        .unwrap_err();
    assert_eq!(code, "not_found");

    // A pending CSR has no certificate to renew.
    let (pending_id, _) = begin_csr(&oi, "pending.example.com");
    let (code, msg) = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "renews": pending_id }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("csr_pending"), "{msg}");

    // One pending renewal at a time, and the refusal names it.
    let active_id = csr_certificate(&oi, &["app.example.com"], &["app.example.com"]);
    let first = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "renews": active_id }),
        )
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (code, msg) = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "renews": active_id, "hostnames": ["app.example.com"] }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains(&format!("CSR {first}")), "{msg}");

    // Cancelling it frees the certificate for another.
    oi.call("/tls/certificates/csr/cancel", json!({ "id": first }))
        .unwrap();
    oi.call(
        "/tls/certificates/csr/begin",
        json!({ "renews": active_id }),
    )
    .expect("a cancelled renewal no longer blocks another");
}

/// Deleting the certificate a renewal renews leaves the renewal to finish as
/// an ordinary CSR.
// spec: TLS#certificate-signing-requests
#[test]
fn a_renewal_outlives_the_certificate_it_renews() {
    let oi = TestOi::new();
    let old_id = csr_certificate(&oi, &["app.example.com"], &["app.example.com"]);
    let renewal_id = oi
        .call("/tls/certificates/csr/begin", json!({ "renews": old_id }))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    oi.call("/tls/certificates/delete", json!({ "id": old_id }))
        .expect("the renewed certificate can be deleted");

    let renewal = cert_row(&oi, renewal_id);
    assert_eq!(renewal["state"], "csr_pending");
    assert_eq!(renewal["renews"], json!(null));
}

// spec: TLSM#certificate-signing-requests
#[test]
fn csr_flow_validation_errors() {
    let oi = TestOi::new();

    // One over the cap, so an operator cannot have the runtime build, store
    // and hand back a certificate request of any size they choose.
    let too_many: Vec<String> = (0..101).map(|n| format!("h{n}.example.com")).collect();
    for hostnames in [
        json!([]),
        json!(["  "]),
        json!(["ok.example.com", "not a name"]),
        json!(too_many),
    ] {
        let (code, _) = oi
            .call(
                "/tls/certificates/csr/begin",
                json!({ "hostnames": hostnames }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "{hostnames}");
    }

    let (code, msg) = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "hostnames": ["csr.example.com"], "key_type": "rsa4096" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("rsa4096"), "{msg}");

    let (code, _) = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": 999, "cert_pem": "whatever" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
    let (code, _) = oi
        .call("/tls/certificates/csr/cancel", json!({ "id": 999 }))
        .unwrap_err();
    assert_eq!(code, "not_found");

    // A pending CSR row rejects a garbage certificate and stays pending.
    let begun = oi
        .call(
            "/tls/certificates/csr/begin",
            json!({ "hostnames": ["csr.example.com"] }),
        )
        .unwrap();
    let id = begun["id"].as_i64().unwrap();
    let (code, _) = oi
        .call(
            "/tls/certificates/csr/upload-cert",
            json!({ "id": id, "cert_pem": "not a pem" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    oi.call("/tls/certificates/csr/get", json!({ "id": id }))
        .unwrap();

    // Non-pending rows refuse the CSR sub-operations.
    let (cert_pem, key_pem) = self_signed("active.example.com");
    let uploaded = oi
        .call(
            "/tls/certificates/upload-manual",
            json!({ "cert_pem": cert_pem, "key_pem": key_pem }),
        )
        .unwrap();
    let active_id = uploaded["id"].as_i64().unwrap();
    for method in ["/tls/certificates/csr/get", "/tls/certificates/csr/cancel"] {
        let (code, msg) = oi.call(method, json!({ "id": active_id })).unwrap_err();
        assert_eq!(code, "requirements_invalid");
        assert!(msg.contains("active"), "{method}: {msg}");
    }
}

// spec: TLSM#operator-driven-issuance
#[test]
fn issue_acme_dns_fails_without_policy() {
    let oi = TestOi::new();
    let (code, msg) = oi
        .call(
            "/tls/certificates/issue-acme-dns",
            json!({ "hostname": "nopolicy.example.com" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("issuance failed"), "{msg}");
}

// spec: TLS#issuance
// spec: TLSM#operator-driven-issuance
#[test]
fn issue_acme_dns_is_refused_while_an_issuance_for_the_hostname_is_running() {
    let oi = TestOi::new();
    let _running = oi
        .state
        .tls_coordinator
        .hold_running_for_tests("busy.example.com")
        .expect("the hostname is idle");
    let (code, msg) = oi
        .call(
            "/tls/certificates/issue-acme-dns",
            json!({ "hostname": "busy.example.com" }),
        )
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(msg.contains("busy.example.com"), "{msg}");
}

// spec: TLSM#retry-blocks
#[test]
fn retry_block_set_list_clear_roundtrip() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/tls/retry-blocks/list", json!({})).unwrap()["blocks"],
        json!([])
    );

    oi.call(
        "/tls/retry-blocks/set",
        json!({ "hostname": "stuck.example.com", "reason": "rate limited" }),
    )
    .unwrap();
    let listed = oi.call("/tls/retry-blocks/list", json!({})).unwrap();
    let blocks = listed["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["hostname"], "stuck.example.com");
    assert_eq!(blocks[0]["set_by"], "operator");
    assert_eq!(blocks[0]["reason"], "rate limited");

    let cleared = oi
        .call(
            "/tls/retry-blocks/clear",
            json!({ "hostname": "stuck.example.com" }),
        )
        .unwrap();
    assert_eq!(cleared["cleared"], true);
    let cleared = oi
        .call(
            "/tls/retry-blocks/clear",
            json!({ "hostname": "stuck.example.com" }),
        )
        .unwrap();
    assert_eq!(cleared["cleared"], false);
}

// spec: TLSM#hostname-view
// spec: TLSM#issuance-attempts
#[test]
fn hostname_and_attempt_rollups_start_empty() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/tls/hostnames/list", json!({})).unwrap()["hostnames"],
        json!([])
    );
    assert_eq!(
        oi.call("/tls/certificates/attempts/list", json!({}))
            .unwrap()["attempts"],
        json!([])
    );
}

// spec: TLSM#issuance-attempts
#[test]
fn an_attempts_limit_outside_1_to_500_is_refused() {
    let oi = TestOi::new();
    for limit in [0, -1, 501] {
        let (code, _) = oi
            .call("/tls/certificates/attempts/list", json!({ "limit": limit }))
            .expect_err("out-of-range limit");
        assert_eq!(code, "requirements_invalid", "limit {limit}");
    }
    for limit in [1, 500] {
        oi.call("/tls/certificates/attempts/list", json!({ "limit": limit }))
            .unwrap();
    }
}

// spec: TLSM#policies
// The FK refusal arrived as `not_found: db error: FOREIGN KEY constraint
// failed`, naming neither the provider nor the remedy, and handing a client
// the wrong error code to key off.
#[test]
fn set_acme_dns_names_an_unknown_provider() {
    let oi = TestOi::new();
    let (code, msg) = oi
        .call(
            "/tls/policies/set",
            json!({ "hostname": "a.example.com", "strategy": "acme", "dns_provider": "aws-prd" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("aws-prd"), "should name the provider: {msg}");
    assert!(
        !msg.contains("FOREIGN KEY"),
        "should not leak the constraint: {msg}"
    );
}

// spec: TLS#policies
// A pattern that matches nothing stored a policy row indistinguishable in the
// list from one that works.
#[test]
fn set_acme_dns_refuses_a_pattern_that_can_never_match() {
    let oi = TestOi::new();
    upsert_route53(&oi, "aws-prod");
    for bad in ["", "*.", "not a hostname", "-bad.example.com", "12345"] {
        let (code, _) = oi
            .call(
                "/tls/policies/set",
                json!({ "hostname": bad, "strategy": "acme", "dns_provider": "aws-prod" }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "should refuse {bad:?}");
    }
}

// spec: TLS#policies
#[test]
fn set_acme_dns_accepts_the_shapes_the_spec_defines() {
    let oi = TestOi::new();
    upsert_route53(&oi, "aws-prod");
    for good in ["*", "*.example.com", "host.example.com"] {
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": good, "strategy": "acme", "dns_provider": "aws-prod" }),
        )
        .unwrap_or_else(|e| panic!("should accept {good:?}: {e:?}"));
    }
}

const TLS_APP: &str = r#"
    app.canopy_type("tamanu");
    let web = app.service("web", 80).exported().http();
    web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .http(80, web.route("/"));
"#;

const UNTYPED_TLS_APP: &str = r#"
    let web = app.service("web", 80).exported().http();
    web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .http(80, web.route("/"));
"#;

fn tls_app(oi: &TestOi, script: &str) {
    oi.call("/apps/create", json!({ "app": "shop", "script": script }))
        .expect("register app");
    oi.install("shop");
}

fn shop_hostname(oi: &TestOi) -> serde_json::Value {
    let list = oi.call("/tls/hostnames/list", json!({})).unwrap();
    list["hostnames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hostname"] == "shop.example.com")
        .cloned()
        .expect("the hostname is in the view")
}

// spec: TLSM#policies
#[test]
fn canopy_policy_set_list_clear_roundtrip() {
    let oi = TestOi::new();
    let set = oi
        .call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": "canopy" }),
        )
        .unwrap();
    assert_eq!(set["ok"], true);

    let listed = oi.call("/tls/policies/list", json!({})).unwrap();
    let policies = listed["policies"].as_array().unwrap();
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0]["hostname"], "*.example.com");
    assert_eq!(policies[0]["strategy"], "canopy");
    assert!(policies[0].get("dns_provider").is_none());

    // Setting it again replaces rather than duplicates.
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "*.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    assert_eq!(
        oi.call("/tls/policies/list", json!({})).unwrap()["policies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    assert_eq!(
        oi.call(
            "/tls/policies/clear",
            json!({ "hostname": "*.example.com" })
        )
        .unwrap()["ok"],
        true
    );
}

// spec: TLS#policies
#[test]
fn canopy_policy_refuses_a_pattern_that_can_never_match() {
    let oi = TestOi::new();
    for bad in ["", "*.", "not a hostname"] {
        let (code, _) = oi
            .call(
                "/tls/policies/set",
                json!({ "hostname": bad, "strategy": "canopy" }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "should refuse {bad:?}");
    }
}

// spec: TLSM#policies
#[test]
fn canopy_policy_replaces_an_acme_dns_policy_for_the_same_pattern() {
    let oi = TestOi::new();
    upsert_route53(&oi, "aws-prod");
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "acme", "dns_provider": "aws-prod" }),
    )
    .unwrap();
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    let policies = oi.call("/tls/policies/list", json!({})).unwrap()["policies"].clone();
    assert_eq!(policies.as_array().unwrap().len(), 1);
    assert_eq!(policies[0]["strategy"], "canopy");

    // The provider is no longer referenced, so it can be removed.
    assert_eq!(
        oi.call("/tls/dns-providers/delete", json!({ "name": "aws-prod" }))
            .unwrap()["ok"],
        true
    );
}

// spec: TLSM#hostname-view
// spec: CHAIN#default-chain
#[test]
fn an_app_with_no_canopy_type_follows_the_proxy_alone() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    let host = shop_hostname(&oi);
    assert!(host["pin"].is_null());
    assert_eq!(host["chain"]["strategies"], json!(["http01"]));
    assert_eq!(host["chain"]["responsible"], "http01");
    assert!(host["chain"]["fall_through_at"].is_null());
}

// spec: TLSM#hostname-view
// spec: CHAIN#hostnames-with-no-certificate
#[test]
fn a_typed_app_on_a_host_not_enrolled_goes_straight_to_the_proxy() {
    let oi = TestOi::new();
    tls_app(&oi, TLS_APP);
    let host = shop_hostname(&oi);
    assert!(host["pin"].is_null());
    assert_eq!(host["chain"]["strategies"], json!(["canopy", "http01"]));
    assert_eq!(
        host["chain"]["responsible"], "http01",
        "with no enrolment to ask under, a hostname with no certificate does not wait for Canopy"
    );
}

// spec: TLSM#hostname-view
// spec: TCAN#hostnames-pinned-to-canopy
#[test]
fn a_hostname_nothing_can_ask_canopy_about_does_not_read_as_in_progress() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    let host = shop_hostname(&oi);
    assert_eq!(
        host["status"], "error",
        "no app declaring it has a Canopy type, so nothing will ever ask"
    );
    assert!(
        host["next_issuance_source"].is_null(),
        "nothing is coming, so the view does not promise issuance"
    );
}

// spec: TLSM#hostname-view
// spec: CHAIN#hostnames-with-no-certificate
#[test]
fn a_hostname_waiting_out_a_refusal_says_when_it_is_asked_again() {
    let oi = TestOi::enrolled_in_canopy();
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    let until = jiff::Timestamp::now().as_second() + 3_600;
    oi.state.db.call(move |db| {
        crate::runtime::tls::store::put_chain_row(
            db,
            "shop.example.com",
            &crate::runtime::tls::chain::Row {
                identity: crate::runtime::tls::chain::Identity::NONE,
                strategy: crate::runtime::tls::chain::Strategy::Canopy,
                since: 0,
                open_order_since: None,
                retry_not_before: Some(until),
            },
            Some("refused"),
        )
        .unwrap();
    });

    let host = shop_hostname(&oi);
    assert_eq!(host["next_issuance_source"], "debounce");
    assert_eq!(host["next_issuance_at"], until);
}

// spec: TLSM#hostname-view
// spec: TCAN#hostnames-pinned-to-canopy
#[test]
fn a_hostname_pinned_to_canopy_is_waiting_on_it_once_the_host_is_enrolled() {
    let oi = TestOi::enrolled_in_canopy();
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    let host = shop_hostname(&oi);
    assert_eq!(
        host["pin"],
        json!({ "strategy": "canopy", "source": "policy", "pattern": "shop.example.com" })
    );
    assert_eq!(host["chain"]["responsible"], "canopy");
    assert_eq!(host["status"], "pending");
    assert_eq!(host["next_issuance_source"], "immediate");
}

// spec: TLSM#hostname-view
// spec: TCAN#hostnames-pinned-to-canopy
// spec: TLS#certificate-status
#[test]
fn a_hostname_pinned_to_canopy_stays_with_it_while_the_host_is_not_enrolled() {
    let oi = TestOi::new();
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    let host = shop_hostname(&oi);
    assert_eq!(host["chain"]["responsible"], "canopy");
    assert_eq!(
        host["status"], "error",
        "nothing can be asked until the host is enrolled"
    );
    assert!(host["next_issuance_source"].is_null());
}

// spec: TLSM#certificates
// spec: CHAIN#cycles
#[test]
fn a_certificate_an_operator_uploads_is_acted_on_at_once() {
    let oi = TestOi::enrolled_in_canopy();
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();

    // The decisions read the proxy's cache, which wants a reactor.
    let asking = |oi: &TestOi| {
        oi.block_on(async {
            oi.state
                .tls_coordinator
                .chain_decisions(Some("shop.example.com"))
                .expect("the decisions can be made")
                .remove("shop.example.com")
                .expect("the hostname is on a chain")
                .act
        })
    };
    assert_eq!(
        asking(&oi),
        crate::runtime::tls::state::ChainAct::AskCanopy,
        "with nothing serving it, Canopy is to be asked"
    );

    let (pem, key) = self_signed("shop.example.com");
    oi.call(
        "/tls/certificates/upload-manual",
        json!({ "cert_pem": pem, "key_pem": key }),
    )
    .unwrap();

    assert_eq!(
        asking(&oi),
        crate::runtime::tls::state::ChainAct::Wait,
        "the certificate the operator uploaded is what the next decision rests on"
    );
}

// spec: TLS#dns-providers
// spec: TLS#retry-blocks-and-retries
#[test]
fn a_retry_waiting_on_a_zone_has_the_zones_read_once() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    let asked = || oi.state.tls_coordinator.zones_asked_for_since();
    let retry = |hostname: &str| {
        oi.call("/tls/certificates/retry", json!({ "hostname": hostname }))
            .unwrap();
    };
    upsert_route53(&oi, "p");
    assert!(asked(), "a changed provider is read at once");

    retry("shop.example.com");
    assert!(asked());
    for _ in 0..2 {
        oi.block_on(async {
            oi.state.tls_coordinator.forget_chain_state();
            oi.state.tls_coordinator.drive();
        });
        assert!(
            !shop_hostname(&oi)["force_retry_at"].is_null(),
            "the retry waits for the cover to be known"
        );
        assert!(
            !asked(),
            "a read that fails is repeated when due, not on every tick"
        );
    }
    retry("shop.example.com");
    assert!(asked(), "another retry asks again");

    retry("elsewhere.example.com");
    assert!(
        !asked(),
        "nothing waits on a zone for a hostname not managed"
    );
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "http01" }),
    )
    .unwrap();
    retry("shop.example.com");
    assert!(!asked(), "its chain does not rest on a zone");
}

// spec: TLSM#operator-driven-issuance
// spec: TLS#retry-blocks-and-retries
#[test]
fn a_retry_for_a_hostname_canopy_is_not_part_of_does_not_linger() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    oi.call(
        "/tls/certificates/retry",
        json!({ "hostname": "shop.example.com" }),
    )
    .unwrap();
    assert!(
        shop_hostname(&oi)["force_retry_at"].is_null(),
        "nothing would ever consume the queued retry, so it must not wait for one"
    );
}

// spec: TLSM#operator-driven-issuance
// spec: TLS#retry-blocks-and-retries
#[test]
fn a_retry_for_a_hostname_canopy_can_be_asked_about_waits_for_the_report_tick() {
    let oi = TestOi::enrolled_in_canopy();
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/policies/set",
        json!({ "hostname": "shop.example.com", "strategy": "canopy" }),
    )
    .unwrap();
    oi.call(
        "/tls/certificates/retry",
        json!({ "hostname": "shop.example.com" }),
    )
    .unwrap();
    assert!(!shop_hostname(&oi)["force_retry_at"].is_null());
}

// spec: TLSM#operator-driven-issuance
// spec: TLS#retry-blocks-and-retries
#[test]
fn a_retry_is_not_left_queued_for_a_tick_that_would_skip_the_hostname() {
    let oi = TestOi::new();
    // A typed app, but the host is not enrolled: the chain skips Canopy for a
    // hostname with no certificate, so no report tick would ever take the retry.
    tls_app(&oi, TLS_APP);
    oi.call(
        "/tls/certificates/retry",
        json!({ "hostname": "shop.example.com" }),
    )
    .unwrap();
    assert!(
        shop_hostname(&oi)["force_retry_at"].is_null(),
        "the view must not promise work nothing will do"
    );
}

// spec: TLSM#hostname-view
// spec: TLS#hostname-state
// spec: TCAN#serving-and-observation
#[test]
fn a_canopy_certificate_is_in_the_hostname_view_like_any_other() {
    let oi = TestOi::new();
    tls_app(&oi, TLS_APP);

    let now = jiff::Timestamp::now().as_second();
    let pem = {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = CertificateParams::new(vec!["shop.example.com".to_owned()]).unwrap();
        params.distinguished_name = DistinguishedName::new();
        params.not_before = time::OffsetDateTime::from_unix_timestamp(now - 86_400).unwrap();
        params.not_after = time::OffsetDateTime::from_unix_timestamp(now + 89 * 86_400).unwrap();
        params.self_signed(&key).unwrap().pem()
    };
    oi.state.db.call(move |db| {
        crate::runtime::tls::store::insert_certificate(
            db,
            crate::runtime::tls::store::NewCertificate {
                hostname: "shop.example.com",
                requested_hostnames: Some(&["shop.example.com"]),
                state: crate::runtime::tls::TlsCertState::Active,
                origin: crate::runtime::tls::TlsCertOrigin::Canopy,
                cert_pem: Some(&pem),
                csr_pem: None,
                key_ciphertext: &[0u8; 8],
                key_type: crate::runtime::tls::KeyType::EcdsaP256,
                metadata: crate::runtime::tls::store::CertMetadata {
                    issuer: Some("CN=Fake LE".to_owned()),
                    not_before: Some(now - 86_400),
                    not_after: Some(now + 89 * 86_400),
                    serial: Some("01".to_owned()),
                    self_signed: false,
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap();
    });

    let host = shop_hostname(&oi);
    assert_eq!(host["status"], "active");
    assert_eq!(host["active_cert"]["origin"], "canopy");
    assert_eq!(host["active_cert"]["issuer"], "CN=Fake LE");
    assert_eq!(host["active_cert"]["not_after"], now + 89 * 86_400);
    assert_eq!(host["last_issuance"]["kind"], "canopy");
    assert_eq!(host["chain"]["responsible"], "canopy");
    assert!(
        host["chain"]["next_cycle_at"].as_i64().unwrap() > now,
        "a working certificate is left alone until its renewal point"
    );
    assert!(host["chain"]["fall_through_at"].is_null());

    let certs = oi.call("/tls/certificates/list", json!({})).unwrap();
    assert_eq!(certs["certificates"][0]["origin"], "canopy");
}

/// Tailscale issuance logs attempts just as ACME-DNS does, so the kind of the
/// last issuance is what the attempt produced, not ACME-DNS by assumption.
// spec: TLSM#hostname-view
#[test]
fn the_last_issuance_is_kinded_by_the_certificate_it_produced() {
    use crate::runtime::tls::{AttemptOutcome, AttemptTrigger, state, store};

    let oi = TestOi::new();
    let now = jiff::Timestamp::now().as_second();
    let (pem, _) = self_signed("node.tail1234.ts.net");
    let cert_id = oi
        .state
        .db
        .call(move |db| -> rusqlite::Result<i64> {
            let id = store::insert_certificate(
                db,
                store::NewCertificate {
                    hostname: "node.tail1234.ts.net",
                    requested_hostnames: None,
                    state: crate::runtime::tls::TlsCertState::Active,
                    origin: crate::runtime::tls::TlsCertOrigin::Tailscale,
                    cert_pem: Some(&pem),
                    csr_pem: None,
                    key_ciphertext: &[0u8; 8],
                    key_type: crate::runtime::tls::KeyType::EcdsaP256,
                    metadata: store::CertMetadata {
                        not_before: Some(now - 60),
                        not_after: Some(now + 89 * 86_400),
                        ..Default::default()
                    },
                    note: None,
                    acme_account_id: None,
                    renews: None,
                },
            )?;
            let attempt = store::insert_attempt(
                db,
                "node.tail1234.ts.net",
                crate::runtime::tls::chain::Strategy::Tailscale,
                AttemptTrigger::OnDemand,
            )?;
            store::finalize_attempt(db, attempt, AttemptOutcome::Success, Some(id), None)?;
            Ok(id)
        })
        .unwrap();

    let view = |oi: &TestOi| {
        let snapshot = oi
            .state
            .db
            .call(|db| state::Snapshot::load(db, state::ChainEnv::none()))
            .unwrap();
        let st = state::compute_state(&snapshot, "node.tail1234.ts.net");
        super::project_hostname_state(&Default::default(), &snapshot, &st, None)
    };

    let host = view(&oi);
    assert_eq!(host["last_issuance"]["kind"], "tailscale");
    assert_eq!(host["last_issuance"]["cert_id"], cert_id);
    assert!(host["last_issuance"]["provider"].is_null());

    // With the certificate gone the attempt says nothing about how anything
    // serving was obtained, so it is not reported under a guessed kind.
    oi.state
        .db
        .call(move |db| store::delete_certificate(db, cert_id))
        .unwrap();
    assert!(view(&oi)["last_issuance"].is_null());
}

// spec: TLSM#operator-driven-issuance
#[test]
fn issue_acme_dns_names_the_chain_of_a_hostname_acme_is_no_strategy_for() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    let (code, msg) = oi
        .call(
            "/tls/certificates/issue-acme-dns",
            json!({ "hostname": "shop.example.com" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("its chain is http01"), "{msg}");
}

// spec: TLSM#hostname-view
// spec: TLS#hostname-state
#[test]
fn the_hostname_view_shows_what_the_proxy_holds() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);

    // What gathering the chain's facts read from the proxy's cache is what the
    // view shows; nothing re-reads it.
    let env = crate::runtime::tls::state::ChainEnv {
        known: true,
        canopy_not_enrolled: true,
        canopy_types: Default::default(),
        proxy: std::collections::BTreeMap::from([(
            "shop.example.com".to_owned(),
            crate::runtime::tls::state::ProxyHolding::Holds(
                crate::runtime::tls::state::ProxyCert {
                    not_before: Some(1),
                    not_after: Some(i64::MAX / 2),
                    issuer_kind: "acme-staging-v02.api.letsencrypt.org-directory".to_owned(),
                    issuer: Some("CN=Caddy Local Authority".to_owned()),
                    self_signed: true,
                },
            ),
        )]),
    };
    let snapshot = oi
        .state
        .db
        .call(move |db| crate::runtime::tls::state::Snapshot::load(db, env))
        .unwrap();
    let st = crate::runtime::tls::state::compute_state(&snapshot, "shop.example.com");
    let view = super::project_hostname_state(
        &super::Declared {
            apps: std::collections::BTreeSet::from(["shop".to_owned()]),
            ..Default::default()
        },
        &snapshot,
        &st,
        match snapshot.env.proxy.get("shop.example.com") {
            Some(crate::runtime::tls::state::ProxyHolding::Holds(c)) => Some(c),
            _ => None,
        },
    );

    assert_eq!(view["active_cert"]["origin"], "proxy");
    assert_eq!(
        view["active_cert"]["proxy_issuer"],
        "acme-staging-v02.api.letsencrypt.org"
    );
    assert!(view["active_cert"].get("caddy_issuer").is_none());
    assert_eq!(view["active_cert"]["issuer"], "CN=Caddy Local Authority");
    assert_eq!(view["active_cert"]["self_signed"], true);
    assert_eq!(view["status"], "active");
    assert_eq!(
        view["chain"]["responsible"], "http01",
        "a public name's chain is HTTP-01, whatever the proxy happens to have served it with"
    );
    assert_eq!(view["last_issuance"]["kind"], "proxy");
    assert_eq!(
        view["last_issuance"]["provider"],
        "acme-staging-v02.api.letsencrypt.org"
    );
}

// spec: TLSM#policies
// spec: CHAIN#fall-through
#[test]
fn a_policy_that_takes_canopy_out_of_the_chain_ends_its_order_and_no_other() {
    let oi = TestOi::enrolled_in_canopy();
    tls_app(&oi, TLS_APP);
    let ordering = || {
        oi.state.db.call(|db| {
            store::list_chain_rows(db)
                .unwrap()
                .into_iter()
                .any(|r| r.hostname == "shop.example.com" && r.row.open_order_since.is_some())
        })
    };
    oi.state.db.call(|db| {
        store::put_chain_row(
            db,
            "shop.example.com",
            &chain::Row {
                identity: chain::Identity::NONE,
                strategy: chain::Strategy::Canopy,
                since: 1,
                open_order_since: Some(1),
                retry_not_before: None,
            },
            None,
        )
        .unwrap();
    });
    let set = |strategy: &str| {
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": "*.example.com", "strategy": strategy }),
        )
        .unwrap();
        oi.block_on(async { oi.state.tls_coordinator.drive() });
    };

    set("canopy");
    assert!(ordering(), "Canopy is still the one asked");
    set("http01");
    assert!(!ordering());
}

// spec: TLSM#policies
// spec: TLS#policies
#[test]
fn a_policy_names_a_strategy_a_policy_may_pin_to() {
    let oi = TestOi::new();
    upsert_route53(&oi, "aws-prod");
    let set = |params: serde_json::Value| oi.call("/tls/policies/set", params);
    for strategy in ["internal", "canopy", "acme", "http01"] {
        set(json!({ "hostname": "*.example.com", "strategy": strategy })).unwrap();
    }
    for strategy in ["tailscale", "acme_dns", "auto", ""] {
        let (code, _) =
            set(json!({ "hostname": "*.example.com", "strategy": strategy })).unwrap_err();
        assert_eq!(code, "requirements_invalid", "{strategy:?}");
    }
    let (code, msg) = set(json!({
        "hostname": "*.example.com",
        "strategy": "canopy",
        "dns_provider": "aws-prod",
    }))
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("acme strategy only"), "{msg}");
}

// spec: TLS#conflicting-pins
// spec: TLSM#policies
#[test]
fn a_policy_that_contradicts_a_site_ingress_is_refused_by_name() {
    let oi = TestOi::new();
    oi.call(
        "/ingresses/site/create",
        json!({ "name": "portal", "hostname": "portal.example.com", "tls_provider": "internal" }),
    )
    .unwrap();
    let set = |hostname: &str, strategy: &str| {
        oi.call(
            "/tls/policies/set",
            json!({ "hostname": hostname, "strategy": strategy }),
        )
    };
    let (code, msg) = set("Portal.example.com", "canopy").unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("portal") && msg.contains("internal"), "{msg}");
    set("portal.example.com", "internal").expect("the two agree");
    set("*.example.com", "canopy").expect("a wildcard gives way to the site ingress");

    let (_, msg) = set("db.internal", "http01").unwrap_err();
    assert!(msg.contains("internal name"), "{msg}");
}

// spec: TLSM#hostname-view
// spec: CHAIN#pinned-chains
#[test]
fn the_hostname_view_shows_the_site_ingress_that_declares_and_pins_a_hostname() {
    let oi = TestOi::new();
    let portal = || {
        oi.call("/tls/hostnames/list", json!({})).unwrap()["hostnames"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["hostname"] == "portal.example.com")
            .cloned()
    };
    oi.call(
        "/ingresses/site/create",
        json!({ "name": "portal", "hostname": "portal.example.com", "tls_provider": "internal" }),
    )
    .unwrap();
    assert!(portal().is_none(), "nothing is attached to it yet");
    oi.call(
        "/ingresses/site/attach/redirect",
        json!({
            "name": "portal",
            "port": 443,
            "protocol": "http",
            "redirect_url": "https://example.org",
        }),
    )
    .unwrap();

    let host = portal().expect("the site ingress declares it");
    assert_eq!(host["apps"], json!([]));
    assert_eq!(host["site_ingresses"], json!(["portal"]));
    assert_eq!(
        host["pin"],
        json!({ "strategy": "internal", "source": "site_ingress" })
    );
    assert_eq!(host["chain"]["strategies"], json!(["internal"]));
}

// spec: TLSM#hostname-view
#[test]
fn an_apps_hostname_view_names_every_site_ingress_declaring_its_hostnames() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    oi.call(
        "/apps/create",
        json!({ "app": "other", "script": UNTYPED_TLS_APP.replace("443", "8443") }),
    )
    .unwrap();
    oi.install("other");
    for (name, hostname) in [
        ("front", "shop.example.com"),
        ("back", "shop.example.com"),
        ("portal", "portal.example.com"),
    ] {
        oi.call(
            "/ingresses/site/create",
            json!({ "name": name, "hostname": hostname }),
        )
        .unwrap();
        oi.call(
            "/ingresses/site/attach/redirect",
            json!({
                "name": name,
                "port": 9443,
                "protocol": "http",
                "redirect_url": "https://example.org",
            }),
        )
        .unwrap();
    }

    let declared = |params| -> Vec<serde_json::Value> {
        oi.call("/tls/hostnames/list", params).unwrap()["hostnames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| json!([h["hostname"], h["apps"], h["site_ingresses"]]))
            .collect()
    };
    assert_eq!(
        declared(json!({ "app": "shop" })),
        [json!(["shop.example.com", ["shop"], ["back", "front"]])]
    );
    assert_eq!(
        declared(json!({})),
        [
            json!(["portal.example.com", [], ["portal"]]),
            json!(["shop.example.com", ["other", "shop"], ["back", "front"]]),
        ]
    );
}

// spec: TLSM#hostname-view
// spec: TLS#hostname-state
#[test]
fn the_rollup_does_not_walk_the_proxys_cache_itself() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);

    // What the coordinator read is what the view shows, so a page that polls
    // does not read and parse the proxy's certificates on every request.
    let managed = oi.state.managed_ingresses().unwrap();
    let (from_coordinator, env) = oi.block_on(async {
        (
            oi.state
                .tls_coordinator
                .proxy_holdings()
                .expect("the coordinator has read them"),
            oi.state
                .chain_env_for_display(&managed)
                .expect("the rest is read from the database"),
        )
    });
    assert_eq!(env.proxy, from_coordinator);

    // And the rollup still answers.
    assert_eq!(shop_hostname(&oi)["hostname"], "shop.example.com");
}

// spec: TLS#certificate-status
#[test]
fn the_certificate_status_is_the_first_meaning_that_holds() {
    use crate::runtime::tls::state::{
        CertStatus, ChainEnv, ProxyCert, ProxyHolding, certificate_status, compute_state,
    };

    let oi = TestOi::new();
    let load = |oi: &TestOi, proxy: Option<ProxyHolding>| {
        let env = ChainEnv {
            known: true,
            canopy_not_enrolled: true,
            canopy_types: Default::default(),
            proxy: proxy
                .map(|p| std::collections::BTreeMap::from([("shop.example.com".to_owned(), p)]))
                .unwrap_or_default(),
        };
        oi.state
            .db
            .call(move |db| crate::runtime::tls::state::Snapshot::load(db, env))
            .unwrap()
    };
    let status = |oi: &TestOi, proxy: Option<ProxyHolding>| {
        let snapshot = load(oi, proxy);
        let st = compute_state(&snapshot, "shop.example.com");
        certificate_status(&snapshot, &st)
    };
    let now = jiff::Timestamp::now().as_second();
    let proxy_cert = |not_before, not_after| {
        ProxyHolding::Holds(ProxyCert {
            not_before: Some(not_before),
            not_after: Some(not_after),
            issuer_kind: "local".to_owned(),
            issuer: None,
            self_signed: true,
        })
    };

    assert_eq!(
        status(&oi, Some(ProxyHolding::Nothing)),
        Some(CertStatus::Pending),
        "a public name with no certificate has the proxy ordering one"
    );
    // A usable certificate the proxy holds is `active`, and one outside its
    // window is not usable, whatever else is true of it.
    assert_eq!(
        status(&oi, Some(proxy_cert(now - 100, now + 100))),
        Some(CertStatus::Active)
    );
    assert_eq!(
        status(&oi, Some(proxy_cert(now - 200, now - 100))),
        Some(CertStatus::Expired),
        "expired comes before the proxy ordering a replacement"
    );
    assert_eq!(
        status(&oi, Some(proxy_cert(now + 100, now + 200))),
        Some(CertStatus::None),
        "a certificate that has not begun is not usable, and nothing is being acquired"
    );

    // Facts that cannot be read make the status undetermined, never a value.
    assert_eq!(status(&oi, Some(ProxyHolding::Unreadable)), None);
    assert_eq!(status(&oi, None), None);

    // An issuance running, or an operator retry not yet consumed, is an
    // acquisition in progress even where a usable certificate is served.
    let attempt = oi
        .state
        .db
        .call(|db| {
            crate::runtime::tls::store::insert_attempt(
                db,
                "shop.example.com",
                crate::runtime::tls::chain::Strategy::Canopy,
                crate::runtime::tls::AttemptTrigger::OnDemand,
            )
        })
        .unwrap();
    assert_eq!(
        status(&oi, Some(proxy_cert(now - 100, now + 100))),
        Some(CertStatus::Pending)
    );
    oi.state
        .db
        .call(move |db| {
            crate::runtime::tls::store::finalize_attempt(
                db,
                attempt,
                crate::runtime::tls::AttemptOutcome::Success,
                None,
                None,
            )
        })
        .unwrap();
    oi.state
        .db
        .call(|db| crate::runtime::tls::store::set_force_retry(db, "shop.example.com"))
        .unwrap();
    assert_eq!(
        status(&oi, Some(proxy_cert(now - 100, now + 100))),
        Some(CertStatus::Pending)
    );
    oi.state
        .db
        .call(|db| crate::runtime::tls::store::take_force_retry(db, "shop.example.com"))
        .unwrap();

    // A hostname with a retry block is `blocked` before anything else.
    oi.state
        .db
        .call(|db| {
            crate::runtime::tls::store::set_retry_block(
                db,
                "shop.example.com",
                crate::runtime::tls::RetryBlockSource::Operator,
                None,
            )
        })
        .unwrap();
    assert_eq!(
        status(&oi, Some(proxy_cert(now - 200, now - 100))),
        Some(CertStatus::Blocked)
    );
}

// spec: TLSM#conventions
#[test]
fn a_hostname_that_is_not_one_is_refused() {
    let oi = TestOi::new();
    for (method, params) in [
        (
            "/tls/certificates/issue-acme-dns",
            json!({ "hostname": "not a host" }),
        ),
        (
            "/tls/certificates/retry",
            json!({ "hostname": "-bad.example" }),
        ),
        ("/tls/retry-blocks/set", json!({ "hostname": "" })),
        ("/tls/retry-blocks/clear", json!({ "hostname": "1.2.3.4" })),
    ] {
        let (code, _) = oi.call(method, params).unwrap_err();
        assert_eq!(code, "requirements_invalid", "{method}");
    }
}

// spec: TLSM#conventions
// spec: TLSM#retry-blocks
#[test]
fn a_retry_block_names_the_managed_hostname_whatever_its_case() {
    let oi = TestOi::new();
    tls_app(&oi, UNTYPED_TLS_APP);
    oi.call(
        "/tls/retry-blocks/set",
        json!({ "hostname": "Shop.Example.COM", "reason": "held" }),
    )
    .unwrap();
    let listed = oi.call("/tls/retry-blocks/list", json!({})).unwrap();
    assert_eq!(listed["blocks"][0]["hostname"], "shop.example.com");
    assert_eq!(shop_hostname(&oi)["retry_block"]["reason"], "held");

    let cleared = oi
        .call(
            "/tls/retry-blocks/clear",
            json!({ "hostname": "SHOP.example.com" }),
        )
        .unwrap();
    assert_eq!(cleared["cleared"], true);
}

// spec: TLSM#operator-driven-issuance
#[test]
fn issue_acme_dns_is_refused_for_a_hostname_that_takes_a_tailscale_certificate() {
    use crate::runtime::site_ingresses::{
        self, DiscoveryProvider, SiteIngressDef, SiteIngressSource, TlsProvider,
    };

    let oi = TestOi::new();
    oi.state.db.call(|db| {
        site_ingresses::create(
            db,
            &SiteIngressDef {
                name: seedling_protocol::names::SiteIngressName::new("ts-node").unwrap(),
                hostname: "node.tailnet.ts.net".to_owned(),
                description: None,
                source: SiteIngressSource::Discovered {
                    provider: DiscoveryProvider::Tailscale,
                    key: "node".to_owned(),
                },
                tls_provider: TlsProvider::Tailscale,
                stale: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            },
        )
        .unwrap()
    });
    let (code, msg) = oi
        .call(
            "/tls/certificates/issue-acme-dns",
            json!({ "hostname": "node.tailnet.ts.net" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("its chain is tailscale"), "{msg}");
}

// spec: TLSM#hostname-view
#[test]
fn the_hostname_view_of_an_unregistered_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/tls/hostnames/list", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}
