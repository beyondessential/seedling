//! What the proxy's own certificate cache on disk holds for a hostname.
//!
//! The proxy stores certificates at
//! `<caddy_data>/caddy/certificates/<issuer>/<host>/<host>.crt`, where
//! `<issuer>` is `local` for its internal CA or, for example,
//! `acme-v02.api.letsencrypt.org-directory`. One it obtained from an issuer it
//! no longer uses for the hostname stays there beside the current one.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The certificate file for `hostname` under each issuer that has one, with the
/// issuer's directory name.
///
/// An empty answer means the cache was read and holds nothing for the hostname.
/// A cache that could not be read is an error, since that cannot be told from
/// "holds nothing" by looking at the result.
fn cert_paths_for(
    caddy_data_path: &Path,
    hostname: &str,
) -> std::io::Result<Vec<(String, PathBuf)>> {
    let cert_root = caddy_data_path
        .join(super::image::CERT_CACHE_DIR)
        .join("certificates");
    let issuers = match std::fs::read_dir(&cert_root) {
        Ok(issuers) => issuers,
        // The proxy has not written a certificate yet.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in issuers {
        let entry = entry?;
        let issuer_dir = entry.path();
        if !issuer_dir.is_dir() {
            continue;
        }
        let cert_path = issuer_dir.join(hostname).join(format!("{hostname}.crt"));
        if cert_path.try_exists()? {
            found.push((entry.file_name().to_string_lossy().into_owned(), cert_path));
        }
    }
    Ok(found)
}

/// Parsed view of a Caddy-managed certificate read off the certmagic
/// data directory. Used by the OI rollup to show issuer / expiry / "last
/// issued at" for hostnames whose strategy is the runtime default
/// (Caddy's automatic TLS).
#[derive(Debug)]
pub struct CaddyCertView {
    /// The issuer subdir name on disk: `local` for Caddy's internal CA,
    /// or the host of the ACME directory URL (for example
    /// `acme-v02.api.letsencrypt.org-directory`).
    pub issuer_kind: String,
    /// Issuer DN as encoded in the leaf certificate.
    pub issuer: Option<String>,
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    pub self_signed: bool,
}

/// What the proxy's cache says about a hostname.
#[derive(Debug)]
pub enum CertRead {
    /// The cache was read and holds no certificate for the hostname.
    Absent,
    /// A certificate file is there, or the cache could not be read, and what
    /// it holds could not be determined.
    Unreadable,
    Present(CaddyCertView),
}

/// Read the certificate the proxy holds for `hostname`: of those from several
/// issuers, one inside its validity window, and then the latest obtained.
pub fn read_cert_state(caddy_data_path: &Path, hostname: &str, now: i64) -> CertRead {
    let Ok(paths) = cert_paths_for(caddy_data_path, hostname) else {
        return CertRead::Unreadable;
    };
    if paths.is_empty() {
        return CertRead::Absent;
    }
    let mut unreadable = false;
    let mut views = Vec::new();
    for (issuer_kind, path) in paths {
        match read_view(issuer_kind, &path) {
            Some(view) => views.push(view),
            None => unreadable = true,
        }
    }
    let best = views
        .into_iter()
        .max_by_key(|view| (view.valid_at(now) == Some(true), view.not_before));
    match best {
        // One that could not be read may be the one in use, unless there is one
        // that can be served.
        Some(view) if !unreadable || view.valid_at(now) == Some(true) => CertRead::Present(view),
        _ => CertRead::Unreadable,
    }
}

fn read_view(issuer_kind: String, path: &Path) -> Option<CaddyCertView> {
    let pem = std::fs::read_to_string(path).ok()?;
    let parsed = crate::runtime::tls::parse::parse_chain(&pem).ok()?;
    Some(CaddyCertView {
        issuer_kind,
        issuer: parsed.metadata.issuer,
        not_before: parsed.metadata.not_before,
        not_after: parsed.metadata.not_after,
        self_signed: parsed.metadata.self_signed,
    })
}

impl CaddyCertView {
    /// Whether the certificate is inside its validity window at `now`, or
    /// `None` when it does not say what that is.
    fn valid_at(&self, now: i64) -> Option<bool> {
        Some((self.not_before?..=self.not_after?).contains(&now))
    }
}

/// What one look at the proxy's certificate cache found, by hostname. One in
/// neither set has a certificate that could not be read, so that whether a
/// usable one is held for it is unknown rather than no.
#[derive(Default)]
pub(crate) struct Observed {
    /// The cache holds a certificate inside its validity window.
    pub valid: BTreeSet<String>,
    /// The cache was read and holds no certificate inside its validity window:
    /// none at all, or one that has expired or not begun.
    pub not_valid: BTreeSet<String>,
}

// spec: OBS#ingresses
pub(crate) fn observe(
    caddy_data_path: &Path,
    hostnames: &BTreeSet<String>,
    now: jiff::Timestamp,
) -> Observed {
    let now = now.as_second();
    let mut observed = Observed::default();
    for hostname in hostnames {
        let valid = match read_cert_state(caddy_data_path, hostname, now) {
            CertRead::Absent => Some(false),
            CertRead::Unreadable => None,
            CertRead::Present(view) => view.valid_at(now),
        };
        match valid {
            Some(true) => observed.valid.insert(hostname.clone()),
            Some(false) => observed.not_valid.insert(hostname.clone()),
            None => continue,
        };
    }
    observed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tls::test_support::{expired_pem, self_signed_pem};

    fn now() -> i64 {
        jiff::Timestamp::now().as_second()
    }

    fn write_cert(root: &Path, issuer: &str, host: &str, pem: &str) {
        let dir = root.join(format!("caddy/certificates/{issuer}/{host}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{host}.crt")), pem).unwrap();
    }

    fn observe_all(root: &Path, hostnames: &[&str]) -> Observed {
        let hostnames = hostnames.iter().map(|h| (*h).to_owned()).collect();
        observe(root, &hostnames, jiff::Timestamp::now())
    }

    #[test]
    fn a_missing_cache_holds_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(matches!(
            read_cert_state(tmp.path(), "example.com", now()),
            CertRead::Absent
        ));
    }

    #[test]
    fn a_certificate_under_any_issuer_is_found() {
        let tmp = tempfile::TempDir::new().unwrap();
        for issuer in ["local", "acme-v02.api.letsencrypt.org-directory"] {
            let host = format!("{}.example.com", issuer.len());
            write_cert(
                tmp.path(),
                issuer,
                &host,
                &self_signed_pem(&[host.as_str()]),
            );
            assert!(matches!(
                read_cert_state(tmp.path(), &host, now()),
                CertRead::Present(_)
            ));
        }
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn a_certificate_in_its_window_is_read_ahead_of_one_left_by_another_issuer() {
        let host = "app.example.com";
        for (left, current) in [("a-old", "z-new"), ("z-old", "a-new")] {
            let tmp = tempfile::TempDir::new().unwrap();
            write_cert(tmp.path(), left, host, &expired_pem(&[host]));
            write_cert(tmp.path(), current, host, &self_signed_pem(&[host]));
            let CertRead::Present(view) = read_cert_state(tmp.path(), host, now()) else {
                panic!("a certificate is there");
            };
            assert_eq!(view.issuer_kind, current);
        }
    }

    #[test]
    fn one_that_cannot_be_read_is_only_passed_over_for_one_that_can_be_served() {
        let host = "app.example.com";
        let tmp = tempfile::TempDir::new().unwrap();
        write_cert(tmp.path(), "local", host, "not a certificate");
        write_cert(tmp.path(), "other", host, &expired_pem(&[host]));
        assert!(matches!(
            read_cert_state(tmp.path(), host, now()),
            CertRead::Unreadable
        ));
        write_cert(tmp.path(), "other", host, &self_signed_pem(&[host]));
        assert!(matches!(
            read_cert_state(tmp.path(), host, now()),
            CertRead::Present(_)
        ));
    }

    // spec: OBS#ingresses
    #[test]
    fn a_hostname_is_valid_only_with_a_certificate_present_and_in_its_window() {
        let tmp = tempfile::TempDir::new().unwrap();
        for (host, pem) in [
            ("has.example.com", self_signed_pem(&["has.example.com"])),
            ("old.example.com", expired_pem(&["old.example.com"])),
        ] {
            write_cert(tmp.path(), "local", host, &pem);
        }
        let seen = observe_all(
            tmp.path(),
            &["has.example.com", "old.example.com", "missing.example.com"],
        );
        assert_eq!(seen.valid, ["has.example.com".to_owned()].into());
        assert_eq!(
            seen.not_valid,
            [
                "missing.example.com".to_owned(),
                "old.example.com".to_owned()
            ]
            .into(),
            "nothing held is not valid, which is not the same as unreadable"
        );
    }

    // spec: OBS#ingresses
    #[test]
    fn a_certificate_that_cannot_be_read_is_undetermined_not_absent() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_cert(tmp.path(), "local", "bad.example.com", "not a certificate");
        let seen = observe_all(tmp.path(), &["bad.example.com"]);
        assert!(seen.valid.is_empty());
        assert!(seen.not_valid.is_empty());
    }
}
