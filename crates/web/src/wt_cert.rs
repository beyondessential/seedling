use std::time::{Duration, SystemTime};

use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest as _, Sha256};

const CERT_VALIDITY: Duration = Duration::from_secs(7 * 86400);
const ROTATION_LOOKAHEAD: Duration = Duration::from_secs(6 * 86400);
/// How often the rotation task reconsiders the store.
pub const ROTATION_TICK: Duration = Duration::from_secs(3600);
/// How far ahead of expiry the swap happens.
///
/// Must stay larger than [`ROTATION_TICK`] so that some tick always lands
/// inside the window: browsers enforce the certificate's validity period even
/// when the hash is supplied through `serverCertificateHashes`, so presenting
/// an expired certificate fails every new session regardless of which hashes
/// were advertised.
const SWAP_LOOKAHEAD: Duration = Duration::from_secs(2 * 3600);
/// How far before now a new certificate's validity starts.
///
/// A browser judges the validity period by its own clock, so one running a
/// little behind ours would reject a certificate made this instant as not yet
/// valid, and fail every session it was issued for until the clocks met.
const BACKDATING: Duration = Duration::from_secs(3600);

/// The WebTransport endpoint's certificate and the key it certifies.
#[derive(Debug)]
pub struct Identity {
    pub certificate: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Self {
            certificate: self.certificate.clone(),
            key: self.key.clone_key(),
        }
    }
}

impl Identity {
    // spec: WEB#webtransport-certificate
    fn self_signed(not_before: SystemTime, not_after: SystemTime) -> Self {
        // SANs are never checked — browsers validate by hash via serverCertificateHashes.
        let mut params =
            CertificateParams::new(["seedling-web".to_owned()]).expect("hardcoded SAN is valid");
        params.not_before = not_before.into();
        params.not_after = not_after.into();
        let key =
            KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("the provider supports P-256");
        let certificate = params
            .self_signed(&key)
            .expect("a key signs its own certificate");
        Self {
            certificate: certificate.into(),
            key: PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        }
    }
}

pub struct CertEntry {
    pub identity: Identity,
    pub hash: String,
    pub not_after: SystemTime,
}

impl CertEntry {
    fn generate() -> Self {
        let now = SystemTime::now();
        let not_after = now + CERT_VALIDITY;
        let identity = Identity::self_signed(now - BACKDATING, not_after);
        let hash = cert_hash_hex(&identity);
        Self {
            identity,
            hash,
            not_after,
        }
    }
}

fn cert_hash_hex(identity: &Identity) -> String {
    Sha256::digest(&identity.certificate)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// spec: WEB#webtransport-certificate
pub struct CertStore {
    pub current: CertEntry,
    pub next: Option<CertEntry>,
}

impl CertStore {
    pub fn new() -> Self {
        let current = CertEntry::generate();
        tracing::info!(hash = %current.hash, "generated initial WT certificate");
        Self {
            current,
            next: None,
        }
    }

    pub fn cert_hashes(&self) -> Vec<String> {
        let mut hashes = vec![self.current.hash.clone()];
        if let Some(next) = &self.next {
            hashes.push(next.hash.clone());
        }
        hashes
    }

    /// Returns true if the current cert was swapped to next.
    pub fn rotate_if_needed(&mut self) -> bool {
        let now = SystemTime::now();

        // Swap ahead of expiry rather than on it. Swapping on expiry left a
        // window as long as the tick interval in which the endpoint served a
        // certificate that had already expired, and every new session failed
        // TLS for as long as it lasted.
        let swap_at = self
            .current
            .not_after
            .checked_sub(SWAP_LOOKAHEAD)
            .unwrap_or(SystemTime::UNIX_EPOCH);

        if now >= swap_at {
            let new_current = self.next.take().unwrap_or_else(CertEntry::generate);
            let expired = self.current.not_after <= now;
            tracing::info!(
                hash = %new_current.hash,
                expired,
                "rotating WT certificate"
            );
            self.current = new_current;
            self.next = None;
            return true;
        }

        let rotation_threshold = self
            .current
            .not_after
            .checked_sub(ROTATION_LOOKAHEAD)
            .unwrap_or(SystemTime::UNIX_EPOCH);

        if self.next.is_none() && now >= rotation_threshold {
            let next = CertEntry::generate();
            tracing::info!(hash = %next.hash, "pre-generating next WT certificate for rotation");
            self.next = Some(next);
        }

        false
    }

    pub fn current_identity(&self) -> Identity {
        self.current.identity.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WEB#webtransport-certificate
    #[test]
    fn new_generates_current_cert_with_hash() {
        let store = CertStore::new();
        assert_eq!(store.cert_hashes().len(), 1);
        assert_eq!(
            store.cert_hashes()[0].len(),
            64,
            "cert hash is 32 bytes as hex"
        );
        assert!(store.next.is_none());
    }

    // spec: WEB#webtransport-certificate
    // Browsers refuse a certificate pinned by hash whose key is not P-256 or
    // whose validity period is longer than two weeks.
    #[test]
    fn the_certificate_meets_the_custom_certificate_requirements() {
        let identity = CertStore::new().current_identity();
        let (_, certificate) =
            x509_parser::parse_x509_certificate(&identity.certificate).expect("a certificate");
        assert_eq!(certificate.version(), x509_parser::x509::X509Version::V3);
        let key = &certificate.public_key().algorithm;
        assert_eq!(
            key.algorithm,
            x509_parser::oid_registry::OID_KEY_TYPE_EC_PUBLIC_KEY
        );
        let curve = key.parameters.as_ref().and_then(|p| p.as_oid().ok());
        assert_eq!(curve, Some(x509_parser::oid_registry::OID_EC_P256));
        let validity = certificate.validity();
        assert!(validity.is_valid(), "valid from the moment it is made");
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("now is after the epoch")
            .as_secs() as i64;
        let backdated = now - validity.not_before.timestamp();
        assert!(
            backdated >= BACKDATING.as_secs() as i64 - 60,
            "backdated by {backdated}s, so a client clock behind ours still accepts it",
        );
        let days = (validity.not_after.timestamp() - validity.not_before.timestamp()) / 86400;
        assert!(days <= 14, "{days} days");
    }

    // spec: WEB#webtransport-certificate
    #[test]
    fn rotate_if_needed_is_noop_for_fresh_cert() {
        let mut store = CertStore::new();
        let before = store.current.hash.clone();
        assert!(!store.rotate_if_needed(), "fresh cert should not rotate");
        assert_eq!(store.current.hash, before);
        assert!(store.next.is_none(), "not yet in rotation window");
    }

    // spec: WEB#webtransport-certificate
    #[test]
    fn rotate_if_needed_precomputes_next_when_in_rotation_window() {
        let mut store = CertStore::new();
        // Inside ROTATION_LOOKAHEAD but still clear of SWAP_LOOKAHEAD, so the
        // next cert is prepared without the current one being retired.
        store.current.not_after = SystemTime::now() + Duration::from_secs(3 * 3600);
        assert!(
            !store.rotate_if_needed(),
            "not yet within the swap window; should only pre-generate",
        );
        assert!(
            store.next.is_some(),
            "should have pre-generated the next cert",
        );
        let next_hash = store.next.as_ref().unwrap().hash.clone();
        assert_ne!(next_hash, store.current.hash, "next cert must be distinct");

        // cert_hashes reflects both so clients in rotation window accept either.
        let hashes = store.cert_hashes();
        assert_eq!(hashes.len(), 2);
        assert!(hashes.contains(&store.current.hash));
        assert!(hashes.contains(&next_hash));
    }

    // spec: WEB#webtransport-certificate
    #[test]
    fn rotate_if_needed_swaps_expired_current_to_pregenerated_next() {
        let mut store = CertStore::new();
        // Pre-populate a next cert without tripping the swap.
        store.current.not_after = SystemTime::now() + Duration::from_secs(3 * 3600);
        let _ = store.rotate_if_needed();
        let next_hash = store.next.as_ref().unwrap().hash.clone();

        // Now expire the current cert.
        store.current.not_after = SystemTime::now() - Duration::from_secs(1);
        assert!(
            store.rotate_if_needed(),
            "expired current should have rotated",
        );
        assert_eq!(store.current.hash, next_hash, "next became current");
        assert!(store.next.is_none(), "next slot cleared after promotion");
    }

    // spec: WEB#webtransport-certificate
    // The spec requires rotating *before* expiry. Swapping on expiry left the
    // endpoint serving an expired certificate for up to a full tick, and a
    // browser rejects that however the hash was advertised.
    #[test]
    fn rotate_if_needed_swaps_before_the_current_cert_expires() {
        let mut store = CertStore::new();
        store.current.not_after = SystemTime::now() + Duration::from_secs(3 * 3600);
        let _ = store.rotate_if_needed();
        let next_hash = store.next.as_ref().unwrap().hash.clone();

        // Still valid, but now inside the swap window.
        store.current.not_after = SystemTime::now() + Duration::from_secs(60);
        assert!(
            store.rotate_if_needed(),
            "must retire a cert that is about to expire, not wait for expiry",
        );
        assert_eq!(store.current.hash, next_hash, "next became current");
        assert!(
            store.current.not_after > SystemTime::now() + SWAP_LOOKAHEAD,
            "the promoted cert must itself be clear of the swap window",
        );
    }

    // spec: WEB#webtransport-certificate
    // A margin no larger than the tick interval would let a tick straddle
    // expiry, which is the whole failure being fixed.
    #[test]
    fn the_swap_margin_exceeds_the_rotation_tick() {
        assert!(
            SWAP_LOOKAHEAD > ROTATION_TICK,
            "swap margin {SWAP_LOOKAHEAD:?} must exceed tick {ROTATION_TICK:?}",
        );
        assert!(
            ROTATION_LOOKAHEAD > SWAP_LOOKAHEAD,
            "the next cert must be prepared before the swap window opens",
        );
    }

    // spec: WEB#webtransport-certificate
    #[test]
    fn rotate_if_needed_generates_new_current_if_next_missing() {
        // If expiry was reached without a pre-generated `next` (e.g. system
        // clock jumped, or the pre-gen was skipped), rotation must still
        // succeed by generating a fresh cert.
        let mut store = CertStore::new();
        let old_hash = store.current.hash.clone();
        store.current.not_after = SystemTime::now() - Duration::from_secs(1);
        assert!(store.rotate_if_needed());
        assert_ne!(store.current.hash, old_hash);
    }
}
