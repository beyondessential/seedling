use std::path::{Path, PathBuf};

use orion::{
    aead, auth,
    hazardous::kdf::hkdf::{Hkdf, SHA512},
};

use secrecy::{ExposeSecret, SecretString};

use crate::runtime::db::Db;

pub mod key_file;

// spec: SEC#secret-key
// spec: SEC#storage
pub struct Cipher {
    key: aead::SecretKey,
    digest_key: auth::SecretKey,
    breaker_digest_key: auth::SecretKey,
    volume_write_digest_key: auth::SecretKey,
}

/// The context the key digests' subkey is derived under, so that no other use
/// of the secret key can produce the same key.
const KEY_DIGEST_CONTEXT: &[u8] = b"seedling gate key digest v1";

/// The context the breaker digests' subkey is derived under, so that the
/// digests a breaker is compared by and the digests a gate key is compared
/// by cannot be made equal by their bytes.
const BREAKER_DIGEST_CONTEXT: &[u8] = b"seedling breaker digest v1";

/// The context the subkey for digests of a tmpfs volume's declared writes is
/// derived under, so that those digests and the gate key digests cannot be
/// made equal by their bytes.
const VOLUME_WRITE_DIGEST_CONTEXT: &[u8] = b"seedling volume write digest v1";

/// A digest of a gate key under the secret key, which tells keys apart
/// without holding them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyDigest([u8; KeyDigest::LEN]);

impl KeyDigest {
    pub const LEN: usize = 32;

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The digest `bytes` holds, or `None` where they are not the length of
    /// one, as a damaged record's would not be.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Crypto(orion::errors::UnknownCryptoError),
    BadEncoding,
    /// A key file could not be read, written or removed.
    KeyFile {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A key file holds something other than a key.
    InvalidKeyFile {
        path: PathBuf,
    },
    InsecurePermissions {
        path: PathBuf,
        mode: u32,
    },
    /// Neither key file exists while the database holds values protected
    /// under the secret key.
    MissingKey {
        plain: PathBuf,
        sealed: PathBuf,
    },
    /// Neither file of a key that must not be made anew exists.
    NoKey {
        plain: PathBuf,
        sealed: PathBuf,
    },
    /// Whether the host has a hardware key store could not be told.
    KeyStoreUndetermined {
        reason: String,
        opt_out: &'static str,
    },
    /// The host's hardware key store would not seal the key.
    SealFailed {
        reason: String,
        opt_out: &'static str,
    },
    /// The sealed key could not be unsealed.
    UnsealFailed {
        path: PathBuf,
        reason: String,
    },
    /// Both key files exist, and they hold different keys or one of them
    /// cannot be read.
    KeyFilesConflict {
        plain: PathBuf,
        sealed: PathBuf,
        reason: String,
    },
    /// Whether the database holds protected values could not be read.
    Database(rusqlite::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "key file I/O error: {e}"),
            Self::Crypto(_) => write!(f, "cipher operation failed"),
            Self::BadEncoding => write!(f, "key file contains invalid data"),
            Self::KeyFile { path, source } => write!(f, "key file {}: {source}", path.display()),
            Self::InvalidKeyFile { path } => {
                write!(f, "key file {} does not hold a key", path.display())
            }
            Self::MissingKey { plain, sealed } => write!(
                f,
                "neither key file {} nor {} exists, and the database holds values protected \
                 under the secret key; restore the file it was kept in",
                plain.display(),
                sealed.display(),
            ),
            Self::NoKey { plain, sealed } => write!(
                f,
                "neither {} nor {} exists; restore the file the key was kept in",
                plain.display(),
                sealed.display(),
            ),
            Self::KeyStoreUndetermined { reason, opt_out } => write!(
                f,
                "cannot tell whether the host has a hardware key store to seal the key with: \
                 {reason}; pass {opt_out} to keep the key unsealed instead"
            ),
            Self::SealFailed { reason, opt_out } => write!(
                f,
                "cannot seal the key with the host's hardware key store: {reason}; \
                 pass {opt_out} to keep the key unsealed instead"
            ),
            Self::UnsealFailed { path, reason } => {
                write!(f, "cannot unseal the key in {}: {reason}", path.display())
            }
            Self::KeyFilesConflict {
                plain,
                sealed,
                reason,
            } => write!(
                f,
                "key files {} and {} both exist and {reason}; remove the one that does not \
                 hold the key the database was protected under",
                plain.display(),
                sealed.display(),
            ),
            Self::Database(e) => write!(
                f,
                "cannot tell whether the database holds values protected under the secret key: {e}"
            ),
            Self::InsecurePermissions { path, mode } => write!(
                f,
                "key file {} has insecure permissions (0{:o}); expected 0600",
                path.display(),
                mode,
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}

impl From<orion::errors::UnknownCryptoError> for Error {
    fn from(e: orion::errors::UnknownCryptoError) -> Self {
        Self::Crypto(e)
    }
}

impl Cipher {
    /// A cipher under a key that is kept some other way than the secret key.
    pub fn under(key: &key_file::Key) -> Result<Self, Error> {
        Self::from_key(aead::SecretKey::try_from(&key.expose_secret()[..])?)
    }

    fn from_key(key: aead::SecretKey) -> Result<Self, Error> {
        let subkey = |context: &[u8]| -> Result<auth::SecretKey, Error> {
            let mut bytes = [0u8; 32];
            Hkdf::<SHA512>::derive_key(&[], key.unprotected_as_ref(), Some(context), &mut bytes)?;
            Ok(auth::SecretKey::try_from(&bytes[..])?)
        };
        let digest_key = subkey(KEY_DIGEST_CONTEXT)?;
        let breaker_digest_key = subkey(BREAKER_DIGEST_CONTEXT)?;
        let volume_write_digest_key = subkey(VOLUME_WRITE_DIGEST_CONTEXT)?;
        Ok(Self {
            key,
            digest_key,
            breaker_digest_key,
            volume_write_digest_key,
        })
    }

    /// The digest of `canonical` under a subkey derived from the secret key.
    ///
    /// The same bytes digest the same under one secret key and differently
    /// under another, and the digest holds nothing the bytes could be
    /// recovered from.
    ///
    /// orion's `auth` is keyed BLAKE2b-256, so its tag is exactly
    /// [`KeyDigest::LEN`] bytes.
    // spec: GRUN#outcome
    pub fn key_digest(&self, canonical: &[u8]) -> Result<KeyDigest, Error> {
        let tag = auth::authenticate(&self.digest_key, canonical)?;
        KeyDigest::from_bytes(tag.unprotected_as_ref()).ok_or(Error::BadEncoding)
    }

    /// The digest of `canonical` under the breaker subkey, as
    /// [`key_digest`](Self::key_digest) does under its own.
    // spec: LIM#breakers
    pub fn breaker_digest(&self, canonical: &[u8]) -> Result<KeyDigest, Error> {
        let tag = auth::authenticate(&self.breaker_digest_key, canonical)?;
        KeyDigest::from_bytes(tag.unprotected_as_ref()).ok_or(Error::BadEncoding)
    }

    /// The digest of `bytes` under the subkey for a tmpfs volume's applied
    /// write record, as [`key_digest`](Self::key_digest) does under its own.
    // spec: ACTU#applied-write-record
    pub fn volume_write_digest(&self, bytes: &[u8]) -> Result<KeyDigest, Error> {
        let tag = auth::authenticate(&self.volume_write_digest_key, bytes)?;
        KeyDigest::from_bytes(tag.unprotected_as_ref()).ok_or(Error::BadEncoding)
    }

    // spec: SEC#storage
    pub fn encrypt(&self, plaintext: &SecretString) -> Result<Vec<u8>, Error> {
        Ok(aead::seal(&self.key, plaintext.expose_secret().as_bytes())?)
    }

    // spec: SEC#seeds
    pub fn encrypt_bytes(&self, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(aead::seal(&self.key, plaintext)?)
    }

    pub fn decrypt_bytes(&self, ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(aead::open(&self.key, ciphertext)?)
    }

    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<SecretString, Error> {
        let plaintext = aead::open(&self.key, ciphertext)?;
        let s = String::from_utf8(plaintext).map_err(|_| Error::BadEncoding)?;
        Ok(SecretString::new(s.into()))
    }

    /// A cipher under a fresh key held nowhere, for a system with nothing to
    /// keep past the process: tests outside this crate, and stand-ins.
    pub fn ephemeral() -> Self {
        let key = aead::SecretKey::generate().expect("the system's random source works");
        Self::from_key(key).expect("a key derives its subkeys")
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self::for_tests_with(&[42u8; 32])
    }

    #[cfg(test)]
    pub fn for_tests_with(key: &[u8; 32]) -> Self {
        let key = aead::SecretKey::try_from(key).expect("valid test key");
        Self::from_key(key).expect("a key derives its subkey")
    }
}

/// Whether any column of the database that holds a value protected under the
/// secret key holds one.
///
/// Every such column is named `…ciphertext`, so the tables and columns are
/// read from the schema rather than listed here, and a table added later is
/// covered without anyone remembering to add it.
// spec: SEC#secret-key
pub fn protected_values_exist(db: &Db) -> rusqlite::Result<bool> {
    let tables: Vec<String> = {
        let mut stmt = db
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for table in tables {
        let columns: Vec<String> = {
            let mut stmt = db
                .conn
                .prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<_>>()?
        };
        for column in columns.iter().filter(|c| c.ends_with("ciphertext")) {
            let held: bool = db.conn.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM \"{table}\" WHERE \"{column}\" IS NOT NULL)"
                ),
                [],
                |row| row.get(0),
            )?;
            if held {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: SEC#storage
    #[test]
    fn round_trip() {
        let cipher = Cipher::for_tests();
        let plaintext = SecretString::new("hunter2".into());
        let ct = cipher.encrypt(&plaintext).expect("encrypt");
        let got = cipher.decrypt(&ct).expect("decrypt");
        assert_eq!(got.expose_secret(), "hunter2");
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let cipher = Cipher::for_tests();
        let mut ct = cipher
            .encrypt(&SecretString::new("secret".into()))
            .expect("encrypt");
        let last = ct.len() - 1;
        ct[last] ^= 0xff;
        assert!(cipher.decrypt(&ct).is_err());
    }

    #[test]
    fn wrong_key_fails() {
        let cipher = Cipher::for_tests();
        let ct = cipher
            .encrypt(&SecretString::new("secret".into()))
            .expect("encrypt");
        let other = Cipher::for_tests_with(&[1u8; 32]);
        assert!(other.decrypt(&ct).is_err());
    }

    // spec: GRUN#outcome
    #[test]
    fn a_key_digest_is_stable_for_one_secret_key_and_differs_across_secret_keys() {
        let first = Cipher::for_tests_with(&[1u8; 32]);
        let again = Cipher::for_tests_with(&[1u8; 32]);
        let other = Cipher::for_tests_with(&[2u8; 32]);
        let bytes = b"{\"version\":\"1.2.3\"}";

        let digest = first.key_digest(bytes).expect("digests");
        assert_eq!(digest, again.key_digest(bytes).expect("digests"));
        assert_ne!(digest, other.key_digest(bytes).expect("digests"));
        assert_ne!(digest, first.key_digest(b"other").expect("digests"));
    }

    // spec: GRUN#outcome
    #[test]
    fn a_key_digest_is_not_a_plain_hash_of_the_key() {
        use sha2::{Digest, Sha256};
        let digest = Cipher::for_tests().key_digest(b"1").expect("digests");
        assert_eq!(digest.as_bytes().len(), KeyDigest::LEN);
        assert_ne!(digest.as_bytes(), Sha256::digest(b"1").as_slice());
    }

    // spec: GRUN#outcome
    #[test]
    fn a_digest_round_trips_through_its_bytes_and_a_wrong_length_is_refused() {
        let digest = Cipher::for_tests().key_digest(b"1").expect("digests");
        assert_eq!(KeyDigest::from_bytes(digest.as_bytes()), Some(digest));
        assert_eq!(KeyDigest::from_bytes(&digest.as_bytes()[1..]), None);
    }
}
