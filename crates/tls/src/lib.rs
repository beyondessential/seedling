//! The cryptography Seedling's connections use for TLS.
//!
//! It is a crate of its own so that the mesh, which also runs in programs that
//! never speak the operator interface, shares it without that client.

use std::sync::{Arc, LazyLock};

use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::HandshakeSignatureValid,
    crypto::{CryptoProvider, aws_lc_rs, aws_lc_rs::kx_group},
};
use rustls_pki_types::{CertificateDer, SubjectPublicKeyInfoDer};

static PROVIDER: LazyLock<Arc<CryptoProvider>> = LazyLock::new(|| {
    Arc::new(CryptoProvider {
        // spec: TRN#key-exchange
        // Listed here rather than left to the provider's defaults, whose order
        // a Cargo feature decides.
        kx_groups: vec![
            kx_group::X25519MLKEM768,
            kx_group::X25519,
            kx_group::SECP256R1,
            kx_group::SECP384R1,
        ],
        ..aws_lc_rs::default_provider()
    })
});

static SERVER_PROVIDER: LazyLock<Arc<CryptoProvider>> = LazyLock::new(|| {
    Arc::new(CryptoProvider {
        // spec: TRN#key-exchange
        // `rustls` ranks the groups that both ends have by a preference of its
        // own, in which P-384 comes before X25519. With only these two it can
        // choose nothing but the hybrid group, or X25519 where a client lacks
        // that.
        kx_groups: vec![kx_group::X25519MLKEM768, kx_group::X25519],
        ..CryptoProvider::clone(&PROVIDER)
    })
});

/// The crypto provider for operator interface connections.
///
/// Configurations name it explicitly, so a program embedding the client gets
/// the same key exchange whichever provider it installed for itself.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::clone(&PROVIDER)
}

/// The crypto provider for the server's end of a connection.
pub fn server_provider() -> Arc<CryptoProvider> {
    Arc::clone(&SERVER_PROVIDER)
}

/// Make [`provider`] the default for every other TLS connection this process
/// makes.
///
/// # Panics
///
/// If the process already has a default provider.
pub fn install_default_provider() {
    CryptoProvider::clone(&PROVIDER)
        .install_default()
        .expect("a default crypto provider is already installed");
}

pub fn verify_tls12_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls12_signature(
        message,
        cert,
        dss,
        &PROVIDER.signature_verification_algorithms,
    )
}

/// Verify a TLS 1.3 handshake signature made by a raw public key.
///
/// `cert` holds the SubjectPublicKeyInfo itself, not an X.509 certificate, so
/// `rustls::crypto::verify_tls13_signature` would fail to parse it.
pub fn verify_tls13_raw_key_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(cert.as_ref()),
        dss,
        &PROVIDER.signature_verification_algorithms,
    )
}

// spec: TRN#server-identity
// spec: TRN#client-authentication
pub fn signature_schemes() -> Vec<SignatureScheme> {
    PROVIDER
        .signature_verification_algorithms
        .supported_schemes()
}
