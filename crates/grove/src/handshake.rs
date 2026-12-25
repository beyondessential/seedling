//! The TLS handshake of one connection, and what each end learns from it.

use std::{
    fmt,
    sync::{Arc, LazyLock, Mutex},
};

use rustls::{
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
    client::{
        ResolvesClientCert, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs::kx_group},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::{
        ClientHello, ResolvesServerCert,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::CertifiedKey,
};
use snafu::Snafu;

use crate::{
    certificate::{self, CertificateError, Shown},
    id::{MeshId, NodeId},
    key::{Accepted, Algorithm, strongest},
};

// spec: MWIR#connection-opening
const ALPN: &[u8] = b"bes.grove/1";

// spec: MCON#transport-security
static PROVIDER: LazyLock<Arc<CryptoProvider>> = LazyLock::new(|| {
    Arc::new(CryptoProvider {
        kx_groups: vec![kx_group::X25519MLKEM768],
        ..CryptoProvider::clone(&seedling_tls::provider())
    })
});

/// A mesh key with the certificate for it.
#[derive(Clone)]
pub(crate) struct Credential {
    pub(crate) algorithm: Algorithm,
    pub(crate) certified: Arc<CertifiedKey>,
}

/// Why the certificate the other end presented was not taken.
#[derive(Debug, Snafu)]
pub(crate) enum Refused {
    #[snafu(display("{source}"), context(false))]
    Certificate { source: CertificateError },
    #[snafu(display("its identity key is of an algorithm not accepted here"))]
    IdentityAlgorithm,
    #[snafu(display("it is in another mesh"))]
    OtherMesh,
    #[snafu(display("it is {found}, and not the node this connection is for"))]
    OtherNode { found: NodeId },
}

#[derive(Debug, Default)]
struct Learnt {
    presented: Option<Algorithm>,
    shown: Option<Shown>,
    refused: Option<Refused>,
}

/// One connection's handshake: what this end shows and what it asks of the
/// other.
pub(crate) struct Handshake {
    accepted: Accepted,
    credentials: Vec<Credential>,
    /// The mesh the other end has to be in, where the stealth secret is one of
    /// a mesh this node is or was in.
    mesh: Option<MeshId>,
    /// The node this connection is meant to reach.
    node: Option<NodeId>,
    learnt: Mutex<Learnt>,
}

/// What a finished handshake has shown of the other end.
pub(crate) struct Outcome {
    pub(crate) shown: Shown,
    /// The algorithm of the mesh key this end presented.
    pub(crate) presented: Algorithm,
}

impl Handshake {
    pub(crate) fn new(
        accepted: Accepted,
        credentials: Vec<Credential>,
        mesh: Option<MeshId>,
        node: Option<NodeId>,
    ) -> Arc<Self> {
        Arc::new(Self {
            accepted,
            credentials,
            mesh,
            node,
            learnt: Mutex::default(),
        })
    }

    pub(crate) fn server(self: &Arc<Self>) -> rustls::ServerConfig {
        let mut tls = rustls::ServerConfig::builder_with_provider(PROVIDER.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("the provider has TLS 1.3")
            .with_client_cert_verifier(self.clone())
            .with_cert_resolver(self.clone());
        // spec: MWIR#connection-opening
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.send_tls13_tickets = 0;
        tls.max_early_data_size = 0;
        tls
    }

    pub(crate) fn client(self: &Arc<Self>) -> rustls::ClientConfig {
        self.client_with(PROVIDER.clone())
    }

    pub(crate) fn client_with(
        self: &Arc<Self>,
        provider: Arc<CryptoProvider>,
    ) -> rustls::ClientConfig {
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("the provider has TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(self.clone())
            .with_client_cert_resolver(self.clone());
        // spec: MWIR#connection-opening
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.enable_sni = false;
        tls.resumption = Resumption::disabled();
        tls.enable_early_data = false;
        tls
    }

    /// What was learnt, once the handshake has finished.
    pub(crate) fn outcome(&self) -> Option<Outcome> {
        let mut learnt = self.learnt.lock().unwrap();
        Some(Outcome {
            shown: learnt.shown.take()?,
            presented: learnt.presented?,
        })
    }

    /// Why this end broke the handshake off, if it did.
    pub(crate) fn refused(&self) -> Option<Refused> {
        self.learnt.lock().unwrap().refused.take()
    }

    // spec: MWIR#connection-opening
    // spec: MIDN#algorithm-changes
    fn present(&self, theirs: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        let ours: Vec<_> = self.credentials.iter().map(|held| held.algorithm).collect();
        let theirs: Vec<_> = theirs
            .iter()
            .copied()
            .filter_map(Algorithm::from_scheme)
            .collect();
        let algorithm = strongest(&ours, &theirs)?;
        let credential = self
            .credentials
            .iter()
            .find(|held| held.algorithm == algorithm)?;
        self.learnt.lock().unwrap().presented = Some(algorithm);
        Some(credential.certified.clone())
    }

    // spec: MWIR#handshake-checks
    fn judge(&self, certificate: &CertificateDer<'_>) -> Result<Shown, Refused> {
        let shown = certificate::read(certificate)?;
        if !self.accepted.identity.contains(&shown.identity.algorithm()) {
            return Err(Refused::IdentityAlgorithm);
        }
        if self.mesh.is_some_and(|mesh| mesh != shown.statement.mesh()) {
            return Err(Refused::OtherMesh);
        }
        let found = shown.identity.node_id();
        if self.node.is_some_and(|node| node != found) {
            return Err(Refused::OtherNode { found });
        }
        Ok(shown)
    }

    fn take(&self, certificate: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let judged = self.judge(certificate);
        let mut learnt = self.learnt.lock().unwrap();
        match judged {
            Ok(shown) => {
                learnt.shown = Some(shown);
                Ok(())
            }
            Err(refused) => {
                learnt.refused = Some(refused);
                // The other end is told only that its certificate was refused.
                Err(rustls::CertificateError::ApplicationVerificationFailure.into())
            }
        }
    }

    /// Whether the other end holds the mesh key in the certificate it showed.
    // spec: MWIR#handshake-checks
    // spec: MIDN#mesh-keys
    fn holds_key(
        &self,
        message: &[u8],
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let learnt = self.learnt.lock().unwrap();
        let key = learnt.shown.as_ref().map(|shown| &shown.mesh_key.key);
        match key {
            Some(key)
                if key.algorithm().scheme() == signed.scheme
                    && key.verifies(message, signed.signature()) =>
            {
                Ok(HandshakeSignatureValid::assertion())
            }
            _ => Err(rustls::CertificateError::BadSignature.into()),
        }
    }

    // spec: MWIR#connection-opening
    fn schemes(&self) -> Vec<SignatureScheme> {
        self.accepted
            .mesh
            .iter()
            .map(|algorithm| algorithm.scheme())
            .collect()
    }
}

impl fmt::Debug for Handshake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Handshake")
    }
}

impl ResolvesServerCert for Handshake {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.present(hello.signature_schemes())
    }
}

impl ResolvesClientCert for Handshake {
    fn resolve(&self, _: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        self.present(schemes)
    }

    fn has_certs(&self) -> bool {
        true
    }
}

fn no_tls12() -> Result<HandshakeSignatureValid, rustls::Error> {
    Err(rustls::PeerIncompatible::Tls12NotOffered.into())
}

impl ServerCertVerifier for Handshake {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.take(certificate)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        _: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.holds_key(message, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for Handshake {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.take(certificate)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        _: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.holds_key(message, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}
