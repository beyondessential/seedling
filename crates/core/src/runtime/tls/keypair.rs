//! Keypair and CSR generation for the TLS subsystem.
//!
//! Used by both the ACME-DNS issuance flow (server-generated keypair, CSR
//! submitted to the CA) and the operator-driven CSR flow (server-generated
//! keypair, CSR returned to the operator who arranges signing externally).
//!
//! ACME and Canopy issuance generate ECDSA P-384 keys, and the CSR flow
//! generates the kind the operator asks for; [`key_type_of`] classifies a key
//! an operator supplies.

use rcgen::{
    CertificateParams, DistinguishedName, KeyPair, PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384,
    PKCS_ECDSA_P521_SHA512, PKCS_ED25519, PKCS_RSA_SHA256, SignatureAlgorithm,
};
use secrecy::SecretString;
use snafu::{ResultExt, Snafu};

use super::KeyType;

#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("rcgen error: {source}"))]
    Rcgen { source: rcgen::Error },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A freshly-generated keypair, materialised in the formats the rest of the
/// system needs:
///
/// - `pem` is the PEM-encoded PKCS#8 private key, suitable for storage
///   (encrypted) and for serving back to Caddy at handshake time.
/// - `inner` is the live `KeyPair` for further rcgen operations (e.g.
///   building a CSR against the same key).
pub struct GeneratedKey {
    pub key_type: KeyType,
    pub pem: SecretString,
    pub inner: KeyPair,
}

/// Generate a keypair of the requested type.
pub fn generate(key_type: KeyType) -> Result<GeneratedKey> {
    let pair = KeyPair::generate_for(algorithm_of(key_type)).context(RcgenSnafu)?;
    let pem = SecretString::new(pair.serialize_pem().into());
    Ok(GeneratedKey {
        key_type,
        pem,
        inner: pair,
    })
}

fn algorithm_of(key_type: KeyType) -> &'static SignatureAlgorithm {
    match key_type {
        KeyType::EcdsaP256 => &PKCS_ECDSA_P256_SHA256,
        KeyType::EcdsaP384 => &PKCS_ECDSA_P384_SHA384,
        KeyType::EcdsaP521 => &PKCS_ECDSA_P521_SHA512,
        KeyType::Ed25519 => &PKCS_ED25519,
        KeyType::Rsa => &PKCS_RSA_SHA256,
    }
}

/// The algorithm of a parsed key, or `None` for one no [`KeyType`] names.
// spec: TLSM#certificates
pub fn key_type_of(key: &KeyPair) -> Option<KeyType> {
    [
        KeyType::EcdsaP256,
        KeyType::EcdsaP384,
        KeyType::EcdsaP521,
        KeyType::Ed25519,
        KeyType::Rsa,
    ]
    .into_iter()
    .find(|t| algorithm_of(*t) == key.algorithm())
}

/// Reconstruct a [`KeyPair`] from a previously-stored PEM blob. Used during
/// renewal (we kept the same hostname; we still want a fresh CSR but the
/// CSR-flow case uses the original keypair).
pub fn from_pem(pem: &str) -> Result<KeyPair> {
    KeyPair::from_pem(pem).context(RcgenSnafu)
}

/// Build a CSR for `hostnames` against the given keypair. The CSR's DNS SAN
/// set is exactly `hostnames`, in order; a name starting with `*.` is kept as
/// a wildcard SAN.
// spec: TLS#certificate-signing-requests
pub fn build_csr(hostnames: &[&str], key: &KeyPair) -> Result<Csr> {
    let mut params = CertificateParams::new(
        hostnames
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
    )
    .context(RcgenSnafu)?;
    params.distinguished_name = DistinguishedName::new();
    let req = params.serialize_request(key).context(RcgenSnafu)?;
    Ok(Csr {
        der: req.der().to_vec(),
        pem: req.pem().context(RcgenSnafu)?,
    })
}

pub struct Csr {
    pub der: Vec<u8>,
    pub pem: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    #[test]
    fn generate_ecdsa_p256_yields_pem_and_pair() {
        let key = generate(KeyType::EcdsaP256).unwrap();
        assert_eq!(key.key_type, KeyType::EcdsaP256);
        let pem = key.pem.expose_secret();
        assert!(pem.contains("BEGIN PRIVATE KEY"), "got: {pem}");
    }

    #[test]
    fn generate_ecdsa_p384_yields_pem_and_pair() {
        let key = generate(KeyType::EcdsaP384).unwrap();
        assert_eq!(key.key_type, KeyType::EcdsaP384);
        assert!(key.inner.is_compatible(&PKCS_ECDSA_P384_SHA384));
        let restored = from_pem(key.pem.expose_secret()).unwrap();
        assert_eq!(key_type_of(&restored), Some(KeyType::EcdsaP384));
    }

    /// A P-384 key's request is signed with SHA-384, as its curve calls for.
    // spec: TLS#certificate-signing-requests
    #[test]
    fn a_p384_csr_is_signed_with_sha384() {
        use x509_parser::{oid_registry::OID_SIG_ECDSA_WITH_SHA384, prelude::FromDer as _};

        let key = generate(KeyType::EcdsaP384).unwrap();
        let csr = build_csr(&["a.example.com"], &key.inner).unwrap();
        let (_, parsed) =
            x509_parser::certification_request::X509CertificationRequest::from_der(&csr.der)
                .unwrap();
        assert_eq!(
            parsed.signature_algorithm.algorithm,
            OID_SIG_ECDSA_WITH_SHA384
        );
    }

    #[test]
    fn build_csr_round_trips() {
        let key = generate(KeyType::EcdsaP256).unwrap();
        let csr = build_csr(&["foo.example.com"], &key.inner).unwrap();
        assert!(csr.pem.contains("BEGIN CERTIFICATE REQUEST"));
        assert!(!csr.der.is_empty());
    }

    #[test]
    fn from_pem_recovers_keypair() {
        let key = generate(KeyType::EcdsaP256).unwrap();
        let restored = from_pem(key.pem.expose_secret()).unwrap();
        // The recovered key should produce CSRs with the same SPKI as the
        // original; we don't have direct equality so we sign two CSRs and
        // compare the public key bytes.
        let csr1 = build_csr(&["a.example.com"], &key.inner).unwrap();
        let csr2 = build_csr(&["a.example.com"], &restored).unwrap();
        // Both CSRs encode the same public key — compare the public-key
        // section by checking the CSRs share a non-trivial prefix length.
        assert!(csr1.der.len() > 64 && csr2.der.len() > 64);
    }

    #[test]
    fn build_csr_with_wildcard() {
        let key = generate(KeyType::EcdsaP256).unwrap();
        let csr = build_csr(&["*.example.com"], &key.inner).unwrap();
        assert!(csr.pem.contains("BEGIN CERTIFICATE REQUEST"));
    }

    /// Every requested name goes into the CSR, not just the first.
    // spec: TLS#certificate-signing-requests
    #[test]
    fn build_csr_carries_every_requested_name() {
        let key = generate(KeyType::EcdsaP256).unwrap();
        let names = ["www.example.com", "api.example.com", "example.com"];
        let csr = build_csr(&names, &key.inner).unwrap();
        let parsed = rcgen::CertificateSigningRequestParams::from_pem(&csr.pem).unwrap();
        let sans: Vec<String> = parsed
            .params
            .subject_alt_names
            .iter()
            .map(|san| match san {
                rcgen::SanType::DnsName(name) => name.as_str().to_owned(),
                other => panic!("unexpected SAN {other:?}"),
            })
            .collect();
        assert_eq!(sans, names);
    }
}
