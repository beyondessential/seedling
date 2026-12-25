use std::{io, path::Path, sync::Arc};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use rcgen::{KeyPair, PKCS_ECDSA_P384_SHA384, PKCS_ED25519, PublicKeyData, SignatureAlgorithm};
use rustls::{crypto::aws_lc_rs::sign, sign::CertifiedKey};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

/// Load an identity key from a PKCS#8 DER file, or generate a P-384 key and
/// persist it there if the file does not exist.
// spec: INFRA#file-permissions
// spec: CLI#client-identity-key
// spec: TRN#server-identity
pub fn load_or_generate(path: &Path) -> io::Result<IdentityKey> {
    if path.exists() {
        #[cfg(unix)]
        {
            let mode = path.metadata()?.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "key file {} has insecure permissions (0{:o}); expected 0600",
                        path.display(),
                        mode
                    ),
                ));
            }
        }
        let der = std::fs::read(path)?;
        IdentityKey::from_pkcs8_der(&der).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("key file {}: {e}", path.display()),
            )
        })
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let (key, pkcs8) = IdentityKey::generate_with_pkcs8()?;
        write_new_private_file(path, &pkcs8)?;
        Ok(key)
    }
}

/// Create `path`, which must not exist, readable and writable by its owner
/// alone from the moment it exists, and write `contents` to it.
// spec: INFRA#file-permissions
pub fn write_new_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)?.write_all(contents)
}

/// Why an operator-supplied fingerprint was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidFingerprint {
    /// Not 64 hex characters once normalised.
    NotSha256Hex,
}

impl std::fmt::Display for InvalidFingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSha256Hex => f.write_str(
                "fingerprint must be a SHA-256 digest: 64 hex characters, \
                 optionally prefixed `sha256:`",
            ),
        }
    }
}

impl std::error::Error for InvalidFingerprint {}

/// Canonicalise an operator-supplied fingerprint into the form
/// [`fingerprint`] produces, rejecting anything that could never match one.
///
/// Fingerprints reach the runtime as free text — a CLI flag, a config file, a
/// paste from another tool — and comparison against a real client is
/// byte-for-byte. So a value that is merely *shaped* wrong is not a near
/// miss: it is a key that will never authenticate, and storing it as
/// authorised tells an operator they have granted access they have not.
pub fn parse_fingerprint(s: &str) -> Result<String, InvalidFingerprint> {
    let trimmed = s.trim();
    let body = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if body.len() != 64 || !body.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(InvalidFingerprint::NotSha256Hex);
    }
    Ok(body.to_ascii_lowercase())
}

/// SHA-256 fingerprint of a byte slice, returned as a lowercase hex string.
pub fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------------------
// IdentityKey
// ---------------------------------------------------------------------------

/// The kind of key an [`IdentityKey`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAlgorithm {
    Ed25519,
    /// ECDSA on the P-384 curve, signing with SHA-384.
    P384,
}

impl KeyAlgorithm {
    fn rcgen(self) -> &'static SignatureAlgorithm {
        match self {
            Self::Ed25519 => &PKCS_ED25519,
            Self::P384 => &PKCS_ECDSA_P384_SHA384,
        }
    }
}

/// Why key material was refused as an [`IdentityKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidKey {
    /// Not a PKCS#8 private key for Ed25519 or P-384.
    Unsupported,
    /// A supported key that TLS could not sign with.
    Unusable(String),
}

impl std::fmt::Display for InvalidKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("not a PKCS#8 Ed25519 or P-384 private key"),
            Self::Unusable(why) => write!(f, "key cannot sign TLS handshakes: {why}"),
        }
    }
}

impl std::error::Error for InvalidKey {}

/// An operator interface transport key, server or client: the signing key
/// with its SubjectPublicKeyInfo and that SPKI's fingerprint.
#[derive(Debug)]
pub struct IdentityKey {
    algorithm: KeyAlgorithm,
    signing: Arc<dyn rustls::sign::SigningKey>,
    spki: CertificateDer<'static>,
    fingerprint: String,
}

impl IdentityKey {
    /// Read a DER-encoded PKCS#8 private key.
    // spec: TRN#server-identity
    // spec: TRN#client-authentication
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, InvalidKey> {
        let pkcs8 = PrivatePkcs8KeyDer::from(der);
        [KeyAlgorithm::Ed25519, KeyAlgorithm::P384]
            .into_iter()
            .find_map(|algorithm| {
                KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, algorithm.rcgen())
                    .ok()
                    .map(|pair| (algorithm, pair))
            })
            .ok_or(InvalidKey::Unsupported)
            .and_then(|(algorithm, pair)| Self::from_key_pair(algorithm, &pair))
    }

    /// Generate a new P-384 key in memory.
    pub fn generate() -> io::Result<Self> {
        Ok(Self::generate_with_pkcs8()?.0)
    }

    /// Generate a new P-384 key, returned with its PKCS#8 DER encoding.
    // spec: TRN#server-identity
    // spec: CLI#client-identity-key
    fn generate_with_pkcs8() -> io::Result<(Self, Vec<u8>)> {
        let pair = KeyPair::generate_for(KeyAlgorithm::P384.rcgen()).map_err(io::Error::other)?;
        let key = Self::from_key_pair(KeyAlgorithm::P384, &pair).map_err(io::Error::other)?;
        Ok((key, pair.serialize_der()))
    }

    fn from_key_pair(algorithm: KeyAlgorithm, pair: &KeyPair) -> Result<Self, InvalidKey> {
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pair.serialize_der()));
        let signing = sign::any_supported_type(&private_key)
            .map_err(|e| InvalidKey::Unusable(e.to_string()))?;
        let spki = pair.subject_public_key_info();
        let fingerprint = fingerprint(&spki);
        Ok(Self {
            algorithm,
            signing,
            spki: CertificateDer::from(spki),
            fingerprint,
        })
    }

    pub fn algorithm(&self) -> KeyAlgorithm {
        self.algorithm
    }

    /// The DER-encoded SubjectPublicKeyInfo presented as the raw public key.
    pub fn spki_der(&self) -> &[u8] {
        self.spki.as_ref()
    }

    /// SHA-256 fingerprint of the SPKI, hex-encoded (no prefix).
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// A rustls `CertifiedKey` presenting this key as a raw public key.
    pub fn to_certified_key(&self) -> Arc<CertifiedKey> {
        Arc::new(CertifiedKey::new(
            vec![self.spki.clone()],
            Arc::clone(&self.signing),
        ))
    }
}

// ---------------------------------------------------------------------------
// ClientIdentity
// ---------------------------------------------------------------------------

/// A client's signing identity.
pub struct ClientIdentity {
    key: IdentityKey,
    /// SHA-256 fingerprint of the SPKI, hex-encoded (no prefix).
    pub fingerprint: String,
}

impl From<IdentityKey> for ClientIdentity {
    fn from(key: IdentityKey) -> Self {
        let fingerprint = key.fingerprint.clone();
        Self { key, fingerprint }
    }
}

impl ClientIdentity {
    /// Generate a fresh key in memory without persisting it.
    ///
    /// Used for fingerprint probe connections where the client must present
    /// an RPK client certificate but must not reveal its real identity.
    ///
    /// # Panics
    ///
    /// If the system random number generator fails.
    pub fn ephemeral() -> Self {
        IdentityKey::generate()
            .expect("generating an ephemeral P-384 key")
            .into()
    }

    /// Load from `path`, or generate a new key and persist it there.
    /// Returns `(identity, is_new)`.
    pub fn load_or_generate(path: &Path) -> io::Result<(Self, bool)> {
        let is_new = !path.exists();
        Ok((load_or_generate(path)?.into(), is_new))
    }

    /// Default key path: `$XDG_STATE_HOME/seedling/client.key`.
    // spec: LINUX#per-user-state
    pub fn default_path() -> std::path::PathBuf {
        dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("seedling")
            .join("client.key")
    }

    pub fn algorithm(&self) -> KeyAlgorithm {
        self.key.algorithm
    }

    /// Build a rustls `CertifiedKey` for use as a raw-public-key client cert.
    pub fn to_certified_key(&self) -> Arc<CertifiedKey> {
        self.key.to_certified_key()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use rcgen::PKCS_ECDSA_P256_SHA256;

    use super::*;

    // spec: KEY#authorising-a-key
    #[test]
    fn a_canonical_fingerprint_parses_unchanged() {
        let fp = "a".repeat(64);
        assert_eq!(parse_fingerprint(&fp), Ok(fp.clone()));
    }

    // spec: KEY#authorising-a-key
    // Comparison against a real client is byte-for-byte, so these all had to
    // be normalised rather than stored as given.
    #[test]
    fn case_whitespace_and_a_sha256_prefix_are_normalised() {
        let fp = "a".repeat(64);
        assert_eq!(parse_fingerprint(&fp.to_uppercase()), Ok(fp.clone()));
        assert_eq!(parse_fingerprint(&format!("  {fp}\n")), Ok(fp.clone()));
        assert_eq!(parse_fingerprint(&format!("sha256:{fp}")), Ok(fp.clone()));
        assert_eq!(
            parse_fingerprint(&format!("SHA256:{}", fp.to_uppercase())),
            Ok(fp)
        );
    }

    // spec: KEY#authorising-a-key
    // A wrong-shaped value is not a near miss: it is a key that can never
    // authenticate, and storing it says access was granted when it was not.
    #[test]
    fn a_value_that_could_never_match_is_refused() {
        for bad in [
            "",
            "sha256:",
            &"a".repeat(63),
            &"a".repeat(65),
            &"z".repeat(64),
            "not a fingerprint",
        ] {
            assert_eq!(
                parse_fingerprint(bad),
                Err(InvalidFingerprint::NotSha256Hex),
                "should refuse {bad:?}"
            );
        }
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn write_key_file(path: &Path, der: &[u8]) {
        write_new_private_file(path, der).expect("write key file");
    }

    // spec: INFRA#file-permissions
    // spec: CLI#client-identity-key
    #[test]
    fn load_or_generate_creates_key_with_owner_only_perms() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("client.key");
        let _ = load_or_generate(&path).expect("create key");
        let mode = path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "new key file should be 0600, got 0{mode:o}");
    }

    // spec: INFRA#file-permissions
    // spec: CLI#client-identity-key
    #[test]
    fn load_or_generate_rejects_existing_key_with_group_perms() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("loose.key");
        // Seed the file first with acceptable mode, then relax the mode.
        let _ = load_or_generate(&path).expect("first create");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = load_or_generate(&path).expect_err("should refuse 0644 mode");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    // spec: CLI#client-identity-key
    // spec: TRN#server-identity
    #[test]
    fn a_missing_key_file_gets_a_p384_key_in_pkcs8() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("new.key");
        let key = load_or_generate(&path).expect("create");
        assert_eq!(key.algorithm(), KeyAlgorithm::P384);

        let der = std::fs::read(&path).expect("read key file");
        let pair = KeyPair::from_pkcs8_der_and_sign_algo(
            &PrivatePkcs8KeyDer::from(der.as_slice()),
            &PKCS_ECDSA_P384_SHA384,
        )
        .expect("the file is a PKCS#8 P-384 key");
        assert_eq!(pair.subject_public_key_info(), key.spki_der());
    }

    // spec: TRN#server-identity
    #[test]
    fn a_p384_key_file_reloads_as_the_same_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rt.key");
        let first = load_or_generate(&path).expect("create");
        let second = load_or_generate(&path).expect("reload");
        assert_eq!(second.algorithm(), KeyAlgorithm::P384);
        assert_eq!(first.spki_der(), second.spki_der());
        assert_eq!(first.fingerprint(), second.fingerprint());
    }

    // spec: CLI#client-identity-key
    // spec: TRN#server-identity
    // A key file written by an earlier release, which held Ed25519 keys only,
    // must keep its fingerprint so authorised keys and pinned servers still
    // match.
    #[test]
    fn an_existing_ed25519_key_file_keeps_its_fingerprint() {
        let der = hex(
            "3051020101300506032b657004220420070707070707070707070707070707070707070707070707\
             0707070707070707812100ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c",
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("old.key");
        write_key_file(&path, &der);

        let key = load_or_generate(&path).expect("load Ed25519 key");
        assert_eq!(key.algorithm(), KeyAlgorithm::Ed25519);
        assert_eq!(
            key.spki_der(),
            hex("302a300506032b6570032100\
                 ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c")
        );
        assert_eq!(
            key.fingerprint(),
            "324be2dea8bc44461b0233e51fa48902ed6b1cc671e7739af2551e0bfe68f54e"
        );
    }

    // spec: CLI#client-identity-key
    // spec: TRN#server-identity
    // A key file written by seedling-protocol 0.22.3, whose P-384 keys came from
    // a different cryptography library.
    #[test]
    fn an_existing_p384_key_file_keeps_its_fingerprint() {
        let der = hex(
            "3081b6020100301006072a8648ce3d020106052b8104002204819e30819b0201010430ba002fc1ec\
             cc9b546be5b28bd89d0407b786409a82fc25ded6c13be28a33e79c921a57707e825c9a941488da8c\
             62a7a3a164036200045e89b13683b167f83bf5f2e0d24971f4682c6a5aa2e424ace184594199c1da\
             3738f7e56f34f57e04817bbfa04058b862b1d92d6d5e5bd380eece9d2e95d25292ca782154ae1c14\
             9b96ab73ed147c31ce1945d66a77e8dfbe9640f78717b4881b",
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("old.key");
        write_key_file(&path, &der);

        let key = load_or_generate(&path).expect("load P-384 key");
        assert_eq!(key.algorithm(), KeyAlgorithm::P384);
        assert_eq!(
            key.fingerprint(),
            "b91a8a6d018fc3d160bf58348e164e2e9e85ddf3eeb583aae3ce5899b7f4d364"
        );
    }

    // spec: TRN#client-authentication
    #[test]
    fn a_generated_ed25519_key_has_the_rfc_8410_spki() {
        let pair = KeyPair::generate_for(&PKCS_ED25519).expect("generate Ed25519");
        let key = IdentityKey::from_pkcs8_der(pair.serialized_der()).expect("load Ed25519");
        assert_eq!(key.algorithm(), KeyAlgorithm::Ed25519);
        let mut expected = hex("302a300506032b6570032100");
        expected.extend_from_slice(pair.public_key_raw());
        assert_eq!(key.spki_der(), expected);
        assert_eq!(key.fingerprint(), fingerprint(&expected));
    }

    // spec: CLI#client-identity-key
    // spec: TRN#server-identity
    #[test]
    fn a_key_file_of_another_kind_is_refused_naming_the_file() {
        let p256 = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("generate P-256");
        for (name, der) in [
            ("p256.key", p256.serialize_der()),
            ("junk.key", b"not a key".to_vec()),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(name);
            write_key_file(&path, &der);
            let err = load_or_generate(&path).expect_err(name);
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{name}");
            assert!(
                err.to_string().contains(&path.display().to_string()),
                "{name}: {err}"
            );
            assert_eq!(
                std::fs::read(&path).unwrap(),
                der,
                "{name}: a refused key file is left alone"
            );
        }
    }
}
