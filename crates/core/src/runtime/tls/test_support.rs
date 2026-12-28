//! Shared fixtures for the TLS test modules.

use std::sync::Arc;

use futures_util::future::{BoxFuture, ready};
use seedling_protocol::names::SiteIngressName;

use super::{
    DnsProviderEntry,
    acme::{IssueParams, Issued},
    issuance::Authorities,
};
use crate::runtime::{
    db::{Db, DbHandle},
    secrets::Cipher,
    site_ingress_attachments::{self, AttachmentProtocol, AttachmentTarget, SiteIngressAttachment},
    site_ingresses::{self, DiscoveryProvider, SiteIngressDef, SiteIngressSource, TlsProvider},
};

/// Reaches nothing outside the host: every issuance and every read of a DNS
/// provider's zones fails.
pub(crate) struct NoAuthorities;

const UNREACHABLE: &str = "nothing outside the host is reached in a test";

impl Authorities for NoAuthorities {
    fn acme<'a>(
        &'a self,
        _: &'a DbHandle,
        _: &'a Cipher,
        _: IssueParams<'a>,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(ready(Err(UNREACHABLE.to_owned())))
    }

    fn tailscale<'a>(
        &'a self,
        _: &'a DbHandle,
        _: &'a Arc<Cipher>,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(ready(Err(UNREACHABLE.to_owned())))
    }

    fn zones<'a>(&'a self, _: &'a DnsProviderEntry) -> BoxFuture<'a, Result<Vec<String>, String>> {
        Box::pin(ready(Err(UNREACHABLE.to_owned())))
    }
}

/// A self-signed certificate carrying exactly `sans`, PEM-encoded.
///
/// Resolution and supersession both decide what a row serves by parsing its
/// certificate, so a fixture row needs a certificate that really carries the
/// names the test is about: a placeholder PEM makes the row unservable for
/// anything, and un-retirable besides. Tests that want a row claiming a name
/// its certificate does not carry build that mismatch explicitly, by passing a
/// label and `sans` that disagree.
pub fn self_signed_pem(sans: &[&str]) -> String {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("keypair");
    let mut params =
        rcgen::CertificateParams::new(sans.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
            .expect("params");
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.self_signed(&key).expect("self-sign").pem()
}

/// A self-signed certificate carrying exactly `sans` whose validity window
/// ended long ago.
pub fn expired_pem(sans: &[&str]) -> String {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("keypair");
    let mut params =
        rcgen::CertificateParams::new(sans.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
            .expect("params");
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.not_before = rcgen::date_time_ymd(2000, 1, 1);
    params.not_after = rcgen::date_time_ymd(2001, 1, 1);
    params.self_signed(&key).expect("self-sign").pem()
}

/// A certificate carrying exactly `sans`, signed by a separate CA so its
/// issuer differs from its subject.
///
/// Distinct from [`self_signed_pem`] where it matters: resolution and
/// supersession read self-issuance from the certificate rather than from the
/// stored column, so a test about CA-issued-versus-self-signed has to use
/// certificates that really differ, not a flag that says they do.
pub fn ca_signed_pem(sans: &[&str]) -> String {
    let ca_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("ca keypair");
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca_params.distinguished_name = rcgen::DistinguishedName::new();
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Test CA");
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let issuer = rcgen::Issuer::new(ca_params, ca_key);

    let leaf_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("keypair");
    let mut leaf =
        rcgen::CertificateParams::new(sans.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
            .expect("params");
    leaf.distinguished_name = rcgen::DistinguishedName::new();
    leaf.distinguished_name.push(
        rcgen::DnType::CommonName,
        sans.first().copied().unwrap_or("leaf"),
    );
    leaf.signed_by(&leaf_key, &issuer)
        .expect("ca signs leaf")
        .pem()
}

/// Store a site ingress an operator made, with nothing attached to it.
pub fn site_ingress(db: &Db, name: &str, hostname: &str, mode: TlsProvider) -> SiteIngressName {
    store_site_ingress(db, name, hostname, mode, SiteIngressSource::Manual)
}

/// Store a site ingress the Tailscale discovery provider maintains.
pub fn tailnet_ingress(db: &Db, name: &str, hostname: &str) -> SiteIngressName {
    let source = SiteIngressSource::Discovered {
        provider: DiscoveryProvider::Tailscale,
        key: name.to_owned(),
    };
    store_site_ingress(db, name, hostname, TlsProvider::Tailscale, source)
}

fn store_site_ingress(
    db: &Db,
    name: &str,
    hostname: &str,
    tls_provider: TlsProvider,
    source: SiteIngressSource,
) -> SiteIngressName {
    let name = SiteIngressName::new(name).expect("a valid name");
    site_ingresses::create(
        db,
        &SiteIngressDef {
            name: name.clone(),
            hostname: hostname.to_owned(),
            description: None,
            source,
            tls_provider,
            stale: false,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        },
    )
    .expect("the site ingress is stored");
    name
}

/// Attach a redirect to a site ingress, which is all an ingress needs to be
/// serving something.
pub fn attach_redirect(db: &Db, name: &SiteIngressName, protocol: AttachmentProtocol) {
    site_ingress_attachments::attach(
        db,
        &SiteIngressAttachment {
            site_ingress: name.clone(),
            port: 443,
            protocol,
            target: AttachmentTarget::Redirect {
                url: "https://example.org".to_owned(),
                code: 308,
                preserve_path: true,
            },
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        },
    )
    .expect("the attachment is stored");
}
