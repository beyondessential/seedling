//! DNS provider abstraction for ACME DNS-01 challenges.
//!
//! Each provider implementation is responsible for:
//!
//! - Locating the hosted zone that owns a given FQDN (for providers that
//!   expose multiple zones; single-zone providers just return the configured
//!   zone).
//! - Publishing a `_acme-challenge.<host>` TXT record with a given value.
//! - Removing that record once the challenge is complete (or has failed).
//!
//! Provider credentials are deserialized from the JSON blob stored in
//! `tls_dns_providers.config_ciphertext`.

use std::future::Future;
use std::pin::Pin;

use secrecy::ExposeSecret;
use snafu::Snafu;

use super::{DnsProviderEntry, DnsProviderKind};

pub mod route53;

/// Boxed future alias used by the DNS provider trait so the trait stays
/// dyn-compatible.
type DnsFuture<'a> = Pin<Box<dyn Future<Output = Result<(), DnsError>> + Send + 'a>>;

/// Boxed future of the names of a provider's zones.
type ZonesFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<String>, DnsError>> + Send + 'a>>;

/// A DNS provider that can publish and retract TXT records for ACME-DNS
/// challenges. Implementations must be idempotent: `set_txt` over an
/// existing identical value must succeed, and `clear_txt` against a
/// non-existent record must succeed.
pub trait DnsProvider: Send + Sync {
    /// The names of the public zones the provider holds, as the provider
    /// spells them.
    // spec: TLS#dns-providers
    fn zones(&self) -> ZonesFuture<'_>;

    /// Publish a TXT record at `_acme-challenge.<name>` with the given
    /// value. Returns once the provider's API has accepted the change;
    /// caller is responsible for waiting on propagation.
    fn set_txt<'a>(&'a self, name: &'a str, value: &'a str) -> DnsFuture<'a>;

    /// Remove a TXT record previously set via [`set_txt`]. Implementations
    /// must tolerate the record already being absent.
    fn clear_txt<'a>(&'a self, name: &'a str, value: &'a str) -> DnsFuture<'a>;
}

#[derive(Debug, Snafu)]
pub enum DnsError {
    #[snafu(display("invalid provider config: {message}"))]
    InvalidConfig { message: String },

    #[snafu(display("provider API error: {message}"))]
    Api { message: String },

    #[snafu(display("no hosted zone found for name {name}"))]
    NoZone { name: String },
}

/// Check that `config` has the shape `kind` defines, naming what is wrong
/// where it does not.
// spec: TLSM#dns-providers
pub fn check_config(kind: DnsProviderKind, config: &serde_json::Value) -> Result<(), String> {
    match kind {
        DnsProviderKind::Route53 => serde_json::from_value::<route53::Config>(config.clone())
            .map(drop)
            .map_err(|e| format!("route53 config: {e}")),
    }
}

/// Construct a [`DnsProvider`] from a stored entry.
pub fn build_provider(entry: &DnsProviderEntry) -> Result<Box<dyn DnsProvider>, DnsError> {
    match entry.kind {
        DnsProviderKind::Route53 => {
            let cfg: route53::Config =
                serde_json::from_str(entry.config.expose_secret()).map_err(|e| {
                    InvalidConfigSnafu {
                        message: format!("route53 config: {e}"),
                    }
                    .build()
                })?;
            Ok(Box::new(route53::Route53Provider::new(cfg)))
        }
    }
}

/// The names of the zones `entry` holds, in lower case, without their trailing
/// dots, in order and each once.
// spec: TLS#dns-providers
pub async fn read_zones(entry: &DnsProviderEntry) -> Result<Vec<String>, DnsError> {
    Ok(zone_names(build_provider(entry)?.zones().await?))
}

fn zone_names(zones: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = zones
        .into_iter()
        .map(|zone| zone.trim_end_matches('.').to_ascii_lowercase())
        .filter(|zone| !zone.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Returns the FQDN of the TXT record to publish for an ACME DNS-01
/// challenge against `name`.
///
/// `_acme-challenge.<name>`, with a trailing dot stripped from the input if
/// present, and with a leading `*.` removed: RFC 8555 places a wildcard's
/// challenge at the record for the base domain, so `*.example.com` is
/// validated at `_acme-challenge.example.com`. Leaving the `*.` in produced
/// `_acme-challenge.*.example.com`, which is not a name any zone will hold,
/// so wildcard issuance could never succeed — and nothing rejects a wildcard
/// hostname on the way in, since `build_csr` deliberately preserves wildcard
/// SANs.
// spec: TLS#acme-dns-01-issuance
pub fn challenge_record_name(name: &str) -> String {
    let stripped = name.strip_suffix('.').unwrap_or(name);
    let base = stripped.strip_prefix("*.").unwrap_or(stripped);
    format!("_acme-challenge.{base}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: TLS#dns-providers
    #[test]
    fn zones_are_named_as_hostnames_are_compared() {
        let zones = ["Example.com.", "a.example.com", "example.com.", "."].map(str::to_owned);
        assert_eq!(
            zone_names(zones.into()),
            ["a.example.com".to_owned(), "example.com".to_owned()]
        );
    }

    // spec: TLS#acme-dns-01-issuance
    // RFC 8555 validates a wildcard at the base domain's challenge record.
    // Leaving the `*.` in asked the provider to create
    // `_acme-challenge.*.example.com`, which no zone will hold, so wildcard
    // issuance could never complete.
    #[test]
    fn a_wildcard_is_validated_at_its_base_domain() {
        assert_eq!(
            challenge_record_name("*.example.com"),
            "_acme-challenge.example.com"
        );
        assert_eq!(
            challenge_record_name("*.example.com."),
            "_acme-challenge.example.com"
        );
        assert_eq!(
            challenge_record_name("*.sub.example.com"),
            "_acme-challenge.sub.example.com"
        );
    }

    // spec: TLS#acme-dns-01-issuance
    #[test]
    fn a_literal_star_label_is_not_mistaken_for_a_wildcard_prefix() {
        // Only a leading `*.` is a wildcard; a `*` elsewhere is not.
        assert_eq!(
            challenge_record_name("a.*.example.com"),
            "_acme-challenge.a.*.example.com"
        );
    }

    #[test]
    fn challenge_record_name_strips_trailing_dot() {
        assert_eq!(
            challenge_record_name("foo.example.com"),
            "_acme-challenge.foo.example.com"
        );
        assert_eq!(
            challenge_record_name("foo.example.com."),
            "_acme-challenge.foo.example.com"
        );
    }
}
