use bestool_canopy::enrolment::{Refusal, TicketError};

use super::*;
use crate::runtime::canopy::link::testing::{registration, registration_with};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const PASSPHRASE: &str = "correct horse battery staple";

fn secret(s: &str) -> SecretString {
    SecretString::new(s.into())
}

/// An export of `portable` under [`PASSPHRASE`], as bestool's `canopy export`
/// writes it.
fn export_of(portable: &portable::Registration) -> String {
    let sealed =
        portable::encrypt_with_passphrase(portable, Passphrase::new(secret(PASSPHRASE))).unwrap();
    STANDARD.encode(sealed)
}

fn valid() -> portable::Registration {
    portable_of(registration(SERVER))
}

fn portable_of(r: Registration) -> portable::Registration {
    portable::Registration {
        v: EXPORT_VERSION.to_owned(),
        server_id: Some(r.server_id),
        device_id: Some(r.device_id),
        device_key: Some(r.device_key.expose_secret().to_owned()),
        api_url: Some(r.api_url),
    }
}

fn refusal_of(portable: &portable::Registration) -> String {
    match open_export(&export_of(portable), secret(PASSPHRASE)) {
        Err(CanopyError::Invalid(why)) => why,
        other => panic!("expected the import refused, got {other:?}"),
    }
}

// spec: CNPY#import
#[test]
fn a_valid_export_opens_whatever_whitespace_surrounds_it() {
    let export = format!("\r\n\t {} \n", export_of(&valid()));
    let opened = open_export(&export, secret(PASSPHRASE)).unwrap();
    assert_eq!(opened.server_id, SERVER);
}

// spec: CNPY#import
#[test]
fn an_export_that_is_not_base64_is_refused() {
    let Err(CanopyError::Invalid(why)) = open_export("not base64!", secret(PASSPHRASE)) else {
        panic!("refused");
    };
    assert!(why.contains("base64"), "{why}");
}

// spec: CNPY#import
#[test]
fn an_export_that_is_not_encrypted_is_refused() {
    let plain = STANDARD.encode(br#"{"v":"registration-1"}"#);
    let Err(CanopyError::Invalid(why)) = open_export(&plain, secret(PASSPHRASE)) else {
        panic!("refused");
    };
    assert!(why.contains("not an encrypted"), "{why}");
}

// spec: CNPY#import
#[test]
fn an_export_the_passphrase_does_not_open_is_refused() {
    let Err(CanopyError::Invalid(why)) = open_export(&export_of(&valid()), secret("wrong")) else {
        panic!("refused");
    };
    assert!(why.contains("passphrase"), "{why}");
}

// spec: CNPY#import
#[test]
fn an_export_of_another_version_is_refused() {
    let why = refusal_of(&portable::Registration {
        v: "registration-2".into(),
        ..valid()
    });
    assert!(why.contains("version"), "{why}");
}

// spec: CNPY#import
#[test]
fn an_export_missing_or_emptying_a_member_is_refused() {
    type Break = fn(&mut portable::Registration);
    let cases: [(&str, Break); 8] = [
        ("server_id", |r| r.server_id = None),
        ("server_id", |r| r.server_id = Some(String::new())),
        ("device_id", |r| r.device_id = None),
        ("device_id", |r| r.device_id = Some("  ".into())),
        ("device_key", |r| r.device_key = None),
        ("device_key", |r| r.device_key = Some(String::new())),
        ("api_url", |r| r.api_url = None),
        ("api_url", |r| r.api_url = Some(String::new())),
    ];
    for (member, break_it) in cases {
        let mut broken = valid();
        break_it(&mut broken);
        let why = refusal_of(&broken);
        assert!(why.contains(member), "{member}: {why}");
    }
}

/// A device key from before enrolment minted P-384 keys imports as one minted
/// since does.
// spec: CNPY#import
#[test]
fn an_export_whose_device_key_is_p256_or_p384_opens() {
    for alg in [
        &rcgen::PKCS_ECDSA_P384_SHA384,
        &rcgen::PKCS_ECDSA_P256_SHA256,
    ] {
        let portable = portable_of(registration_with(SERVER, alg));
        let opened = open_export(&export_of(&portable), secret(PASSPHRASE)).unwrap();
        assert_eq!(
            opened.device_key.expose_secret(),
            portable.device_key.as_deref().unwrap()
        );
    }
}

// spec: CNPY#import
#[test]
fn an_export_whose_device_key_is_not_an_ecdsa_p256_or_p384_key_is_refused() {
    for alg in [&rcgen::PKCS_ECDSA_P521_SHA512, &rcgen::PKCS_ED25519] {
        let key = rcgen::KeyPair::generate_for(alg).unwrap();
        let why = refusal_of(&portable::Registration {
            device_key: Some(key.serialize_pem()),
            ..valid()
        });
        assert!(why.contains("P-256 or P-384"), "{alg:?}: {why}");
    }

    let why = refusal_of(&portable::Registration {
        device_key: Some("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n".into()),
        ..valid()
    });
    assert!(why.contains("device_key"), "{why}");

    let why = refusal_of(&portable::Registration {
        device_key: Some("not a key at all".into()),
        ..valid()
    });
    assert!(why.contains("PKCS #8"), "{why}");
}

// spec: CNPY#import
#[test]
fn an_export_whose_api_url_is_not_https_is_refused() {
    let why = refusal_of(&portable::Registration {
        api_url: Some("http://canopy.invalid/".into()),
        ..valid()
    });
    assert!(why.contains("https"), "{why}");
    let why = refusal_of(&portable::Registration {
        api_url: Some("canopy".into()),
        ..valid()
    });
    assert!(why.contains("api_url"), "{why}");
}

// spec: CNPY#enrolment
#[test]
fn an_enrolment_whose_api_url_is_not_https_is_refused() {
    let accepted = portable::Registration {
        api_url: Some("http://canopy.invalid/".into()),
        ..valid()
    };
    match accepted_registration(accepted) {
        Err(CanopyError::Invalid(why)) => assert!(why.contains("https"), "{why}"),
        other => panic!("expected the enrolment refused, got {other:?}"),
    }
}

// spec: CNPY#enrolment
#[test]
fn an_enrolment_canopy_answers_in_full_is_kept() {
    let accepted = accepted_registration(valid()).unwrap();
    assert_eq!(accepted.server_id, SERVER);
    assert_eq!(accepted.api_url, registration(SERVER).api_url);
}

// spec: CNPY#export
#[test]
fn an_export_opens_with_its_own_passphrase_and_no_other() {
    let original = registration(SERVER);
    let first = seal_export(&original).unwrap();
    let second = seal_export(&original).unwrap();
    assert_ne!(
        first.passphrase, second.passphrase,
        "each export has a passphrase of its own"
    );
    // 16 random bytes in unpadded base64.
    assert_eq!(first.passphrase.len(), 22);

    let opened = open_export(&first.export, secret(&first.passphrase)).unwrap();
    assert_eq!(opened.server_id, original.server_id);
    assert_eq!(opened.device_id, original.device_id);
    assert_eq!(opened.api_url, original.api_url);
    assert_eq!(
        opened.device_key.expose_secret(),
        original.device_key.expose_secret()
    );
    assert!(open_export(&first.export, secret(&second.passphrase)).is_err());
}

// spec: CNPY#export
#[test]
fn an_export_is_what_bestool_reads() {
    let original = registration(SERVER);
    let sealed = seal_export(&original).unwrap();
    let bytes = STANDARD.decode(&sealed.export).expect("standard base64");
    let read =
        portable::decrypt_with_passphrase(&bytes, Passphrase::new(secret(&sealed.passphrase)))
            .unwrap();
    assert_eq!(read.v, "registration-1");
    assert_eq!(read.server_id.as_deref(), Some(SERVER));
    assert_eq!(read.device_id, Some(original.device_id));
    assert_eq!(read.api_url, Some(original.api_url));
}

/// A registration exported by bestool 2.4.0's `canopy export`, and the
/// passphrase it printed beside it.
const BESTOOL_EXPORT: &str = include_str!("bestool-export.txt");
const BESTOOL_PASSPHRASE: &str = "bjuC6k2Vo02OxEty7g34VA";

// spec: CNPY#import
#[test]
fn a_registration_bestool_exported_imports() {
    let opened = open_export(BESTOOL_EXPORT, secret(BESTOOL_PASSPHRASE)).unwrap();
    assert_eq!(opened.server_id, "7deb2793-0425-427e-8a19-7213946fa9be");
    assert_eq!(opened.device_id, "11111111-2222-3333-4444-555555555555");
    assert_eq!(opened.api_url, "https://meta.tamanu.app/");
}

// spec: CNPY#enrolment
// spec: CNPM#enrolling
#[tokio::test]
async fn a_ticket_that_is_not_one_is_refused_before_contacting_canopy() {
    for ticket in ["not base64!", &STANDARD.encode(b"plain text, not age")] {
        let refused = BestoolEnroller.enrol(ticket, secret(PASSPHRASE)).await;
        assert!(
            matches!(refused, Err(CanopyError::Invalid(_))),
            "{ticket}: {refused:?}"
        );
    }
}

// spec: CNPM#enrolling
#[test]
fn each_failed_enrolment_is_refused_with_its_own_code() {
    assert!(matches!(
        enrol_error(EnrolError::Ticket {
            source: TicketError::NotBase64
        }),
        CanopyError::Invalid(why) if why.contains("base64")
    ));
    assert!(matches!(
        enrol_error(EnrolError::Refused {
            refusal: Refusal::ChannelBindingRequired
        }),
        CanopyError::Refused(why) if why.contains("channel binding")
    ));
    assert!(matches!(
        enrol_error(EnrolError::BadResponse {
            step: enrolment::Step::Complete,
            source: "not JSON".into(),
        }),
        CanopyError::Refused(why) if why.contains("not JSON")
    ));
    assert!(matches!(
        enrol_error(EnrolError::Setup {
            what: "building the mTLS client",
            source: "no".into(),
        }),
        CanopyError::Internal(_)
    ));
}

// spec: CNPM#enrolling
#[test]
fn an_accepted_enrolment_that_names_no_device_is_refused() {
    let missing = complete(portable::Registration {
        device_id: None,
        ..valid()
    })
    .unwrap_err();
    assert_eq!(missing, "device_id");
}
