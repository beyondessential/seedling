//! Where a key is kept: plain in a key file, or sealed to the host's hardware
//! key store, and the change between the two when the host's configuration calls
//! for the other. The secret key is one, and a mesh identity key is kept under
//! the same rules.

use std::path::{Path, PathBuf};

use orion::aead;
use secrecy::{ExposeSecret, SecretBox, SecretSlice};

use super::{Cipher, Error, protected_values_exist};
use crate::runtime::{db::Db, private_files};

/// The file holding the secret key unsealed. Sealed, it is in the same name with
/// `.sealed` after it.
pub const PLAIN_KEY_FILE: &str = "seedling.db.key";

/// A key as it is kept, whatever it is for.
pub type Key = SecretBox<[u8; 32]>;

pub type KeyStoreError = Box<dyn std::error::Error + Send + Sync>;

/// A hardware key store: something that seals data so that only it can unseal
/// it.
pub trait KeyStore {
    /// Seal `key`, returning what [`unseal`](Self::unseal) takes back.
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, KeyStoreError>;

    /// The key [`seal`](Self::seal) sealed into `sealed`.
    fn unseal(&self, sealed: &[u8]) -> Result<SecretSlice<u8>, KeyStoreError>;
}

/// What a platform found when it looked for the host's hardware key store.
pub enum KeyStoreProbe {
    Present(Box<dyn KeyStore>),
    Absent,
    /// Whether the host has one could not be told, for the reason given.
    Undetermined(String),
}

/// A platform's way of reaching the host's hardware key store.
pub trait KeyStoreProvider {
    /// The platform's opt-out from sealing, as an operator gives it.
    fn opt_out(&self) -> &'static str;

    fn probe(&self) -> KeyStoreProbe;
}

/// The form a key is kept in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyForm {
    Sealed,
    /// Unsealed because the host has no hardware key store.
    Unsealed,
    /// Unsealed because the daemon was started with the opt-out from sealing.
    OptedOut,
}

impl KeyForm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sealed => "sealed",
            Self::Unsealed => "unsealed",
            Self::OptedOut => "opted_out",
        }
    }
}

/// The host's hardware key store, probed only once something needs it.
struct Store<'a> {
    provider: &'a dyn KeyStoreProvider,
    probe: Option<KeyStoreProbe>,
}

impl Store<'_> {
    fn probe(&mut self) -> &KeyStoreProbe {
        let provider = self.provider;
        self.probe.get_or_insert_with(|| provider.probe())
    }
}

impl Cipher {
    /// Load the secret key from the data directory, keeping it in the form
    /// the host calls for, or create one when there is none and nothing in
    /// `db` is protected under a key.
    ///
    /// A missing key beside protected values is an error: a fresh key could
    /// never open them, and would let the runtime start as though they were
    /// not there.
    // spec: SEC#secret-key
    pub fn load_or_create(
        data_dir: &Path,
        provider: &dyn KeyStoreProvider,
        opted_out: bool,
        db: &Db,
    ) -> Result<(Self, KeyForm), Error> {
        let files = KeyFiles::new(data_dir, PLAIN_KEY_FILE);
        let (key, form) = files.load_or_else(provider, opted_out, || {
            if protected_values_exist(db)? {
                return Err(Error::MissingKey {
                    plain: files.plain.clone(),
                    sealed: files.sealed.clone(),
                });
            }
            generate()
        })?;
        let key = aead::SecretKey::try_from(&key.expose_secret()[..])?;
        Ok((Self::from_key(key)?, form))
    }
}

/// A new key, from the system's random source.
pub fn generate() -> Result<Key, Error> {
    let generated = aead::SecretKey::generate()?;
    key_from(generated.unprotected_as_ref()).ok_or(Error::BadEncoding)
}

/// The two files a key can be in, one for each form.
pub struct KeyFiles {
    plain: PathBuf,
    sealed: PathBuf,
}

impl KeyFiles {
    /// The files of the key that is called `name` when plain.
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            plain: dir.join(name),
            sealed: dir.join(format!("{name}.sealed")),
        }
    }

    /// Whether the key is there in either form, readable or not.
    pub fn exist(&self) -> Result<bool, Error> {
        Ok(exists(&self.plain)? || exists(&self.sealed)?)
    }

    /// The file a problem with the key is about: the one that is there, or the
    /// plain one where neither is.
    pub fn at_fault(&self) -> &Path {
        match exists(&self.sealed) {
            Ok(true) => &self.sealed,
            _ => &self.plain,
        }
    }

    /// Discard the key, in whichever form it is.
    pub fn remove(&self) -> Result<(), Error> {
        for path in [&self.plain, &self.sealed] {
            for path in [private_files::temporary_path(path), path.clone()] {
                if exists(&path)? {
                    private_files::remove_durably(&path)
                        .map_err(|source| Error::KeyFile { path, source })?;
                }
            }
        }
        Ok(())
    }

    /// Load a key that is to be there already, keeping it in the form the host
    /// calls for. One that is missing or can't be read is an error, and is left
    /// for whoever asked to decide about.
    // spec: MIDN#identity-keys
    pub fn load(
        &self,
        provider: &dyn KeyStoreProvider,
        opted_out: bool,
    ) -> Result<(Key, KeyForm), Error> {
        self.load_or_else(provider, opted_out, || {
            Err(Error::NoKey {
                plain: self.plain.clone(),
                sealed: self.sealed.clone(),
            })
        })
    }

    /// Load a key, keeping it in the form the host calls for, or take the one
    /// that `missing` gives where neither file exists.
    pub fn load_or_else(
        &self,
        provider: &dyn KeyStoreProvider,
        opted_out: bool,
        missing: impl FnOnce() -> Result<Key, Error>,
    ) -> Result<(Key, KeyForm), Error> {
        let Self { plain, sealed } = self;
        let mut store = Store {
            provider,
            probe: None,
        };

        // spec: SEC#sealing
        let form = if opted_out {
            KeyForm::OptedOut
        } else {
            match store.probe() {
                KeyStoreProbe::Present(_) => KeyForm::Sealed,
                KeyStoreProbe::Absent => KeyForm::Unsealed,
                KeyStoreProbe::Undetermined(reason) => {
                    return Err(Error::KeyStoreUndetermined {
                        reason: reason.clone(),
                        opt_out: provider.opt_out(),
                    });
                }
            }
        };
        let (wanted, other) = match form {
            KeyForm::Sealed => (sealed, plain),
            KeyForm::Unsealed | KeyForm::OptedOut => (plain, sealed),
        };

        for path in [plain, sealed] {
            let temporary = private_files::temporary_path(path);
            if exists(&temporary)? {
                private_files::remove_durably(&temporary).map_err(|source| Error::KeyFile {
                    path: temporary.clone(),
                    source,
                })?;
            }
        }

        let key = match (exists(plain)?, exists(sealed)?) {
            // spec: SEC#changing-form
            (true, true) => {
                let conflict = |reason: String| Error::KeyFilesConflict {
                    plain: plain.clone(),
                    sealed: sealed.clone(),
                    reason,
                };
                let plain_key = read_plain(plain).map_err(|e| conflict(e.to_string()))?;
                let sealed_key =
                    read_sealed(sealed, &mut store).map_err(|e| conflict(e.to_string()))?;
                if plain_key.expose_secret() != sealed_key.expose_secret() {
                    return Err(conflict("they hold different keys".into()));
                }
                plain_key
            }
            (true, false) => read_plain(plain)?,
            (false, true) => read_sealed(sealed, &mut store)?,
            (false, false) => missing()?,
        };

        // spec: SEC#changing-form
        if !exists(wanted)? {
            let contents = match form {
                KeyForm::Sealed => {
                    let KeyStoreProbe::Present(key_store) = store.probe() else {
                        unreachable!("sealing is called for only where a store is");
                    };
                    key_store
                        .seal(key.expose_secret())
                        .map_err(|e| Error::SealFailed {
                            reason: e.to_string(),
                            opt_out: provider.opt_out(),
                        })?
                }
                KeyForm::Unsealed | KeyForm::OptedOut => key.expose_secret().to_vec(),
            };
            // spec: INFRA#file-permissions
            private_files::write_private_file_durably(wanted, &contents).map_err(|source| {
                Error::KeyFile {
                    path: wanted.clone(),
                    source,
                }
            })?;
        }
        if exists(other)? {
            private_files::remove_durably(other).map_err(|source| Error::KeyFile {
                path: other.clone(),
                source,
            })?;
        }

        Ok((key, form))
    }
}

fn key_from(bytes: &[u8]) -> Option<Key> {
    (bytes.len() == 32).then(|| Key::init_with_mut(|key: &mut [u8; 32]| key.copy_from_slice(bytes)))
}

/// Whether anything is at `path`, a link included, so that a link planted
/// where a key file belongs is never written through.
fn exists(path: &Path) -> Result<bool, Error> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::KeyFile {
            path: path.to_owned(),
            source,
        }),
    }
}

/// The bytes of a key file, refusing one others may read.
// spec: INFRA#file-permissions
fn read_private(path: &Path) -> Result<Vec<u8>, Error> {
    let io = |source| Error::KeyFile {
        path: path.to_owned(),
        source,
    };
    if let Some(mode) = private_files::exposed_mode(path).map_err(io)? {
        return Err(Error::InsecurePermissions {
            path: path.to_owned(),
            mode,
        });
    }
    std::fs::read(path).map_err(io)
}

fn read_plain(path: &Path) -> Result<Key, Error> {
    let bytes = read_private(path)?;
    key_from(&bytes).ok_or_else(|| Error::InvalidKeyFile {
        path: path.to_owned(),
    })
}

// spec: SEC#sealing
fn read_sealed(path: &Path, store: &mut Store<'_>) -> Result<Key, Error> {
    let bytes = read_private(path)?;
    let failed = |reason: String| Error::UnsealFailed {
        path: path.to_owned(),
        reason,
    };
    let key = match store.probe() {
        KeyStoreProbe::Present(key_store) => key_store
            .unseal(&bytes)
            .map_err(|e| failed(e.to_string()))?,
        KeyStoreProbe::Absent => return Err(failed("the host has no hardware key store".into())),
        KeyStoreProbe::Undetermined(reason) => {
            return Err(failed(format!(
                "cannot tell whether the host has a hardware key store: {reason}"
            )));
        }
    };
    key_from(key.expose_secret()).ok_or_else(|| failed("what it holds is not a key".into()))
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use secrecy::SecretString;

    use super::*;

    const SEALED_KEY_FILE: &str = "seedling.db.key.sealed";
    const OPT_OUT: &str = "--without-test-store";

    /// A key store that "seals" by prefixing a tag naming itself, so a key
    /// sealed by one store is refused by another.
    struct FakeStore {
        tag: u8,
        refuse_seal: bool,
    }

    impl KeyStore for FakeStore {
        fn seal(&self, key: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
            if self.refuse_seal {
                return Err("the store is locked".into());
            }
            Ok([&[self.tag], key].concat())
        }

        fn unseal(&self, sealed: &[u8]) -> Result<SecretSlice<u8>, KeyStoreError> {
            match sealed.split_first() {
                Some((tag, key)) if *tag == self.tag => Ok(key.to_vec().into()),
                _ => Err("sealed by another store".into()),
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Found {
        Store(u8),
        LockedStore(u8),
        Absent,
        Undetermined,
    }

    struct FakeProvider {
        found: Found,
        probes: Rc<Cell<usize>>,
    }

    impl FakeProvider {
        fn new(found: Found) -> Self {
            Self {
                found,
                probes: Rc::default(),
            }
        }
    }

    impl KeyStoreProvider for FakeProvider {
        fn opt_out(&self) -> &'static str {
            OPT_OUT
        }

        fn probe(&self) -> KeyStoreProbe {
            self.probes.set(self.probes.get() + 1);
            match self.found {
                Found::Store(tag) => KeyStoreProbe::Present(Box::new(FakeStore {
                    tag,
                    refuse_seal: false,
                })),
                Found::LockedStore(tag) => KeyStoreProbe::Present(Box::new(FakeStore {
                    tag,
                    refuse_seal: true,
                })),
                Found::Absent => KeyStoreProbe::Absent,
                Found::Undetermined => KeyStoreProbe::Undetermined("the device is busy".into()),
            }
        }
    }

    struct Host {
        dir: tempfile::TempDir,
        db: Db,
    }

    impl Host {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().expect("tempdir"),
                db: Db::open_in_memory().expect("db"),
            }
        }

        fn plain(&self) -> PathBuf {
            self.dir.path().join(PLAIN_KEY_FILE)
        }

        fn sealed(&self) -> PathBuf {
            self.dir.path().join(SEALED_KEY_FILE)
        }

        fn start(&self, found: Found, opted_out: bool) -> Result<(Cipher, KeyForm), Error> {
            Cipher::load_or_create(
                self.dir.path(),
                &FakeProvider::new(found),
                opted_out,
                &self.db,
            )
        }

        /// Start, and protect a value under the key, so a lost key shows.
        fn start_and_protect(&self, found: Found, opted_out: bool) -> Vec<u8> {
            let (cipher, _) = self.start(found, opted_out).expect("starts");
            let app = seedling_protocol::names::AppName::new("demo").unwrap();
            crate::runtime::apps::secret_params::upsert_secret_param(
                &self.db,
                &cipher,
                &app,
                &seedling_protocol::names::ParamName::new("token").unwrap(),
                &SecretString::new("hunter2".into()),
            )
            .unwrap();
            cipher
                .encrypt(&SecretString::new("probe".into()))
                .expect("encrypts")
        }

        fn opens(&self, found: Found, opted_out: bool, ciphertext: &[u8]) -> KeyForm {
            let (cipher, form) = self.start(found, opted_out).expect("starts");
            assert_eq!(
                cipher
                    .decrypt(ciphertext)
                    .expect("the same key")
                    .expose_secret(),
                "probe"
            );
            form
        }
    }

    // spec: SEC#secret-key
    #[test]
    fn a_fresh_host_with_a_store_seals_a_new_key() {
        let host = Host::new();
        let (_, form) = host.start(Found::Store(1), false).expect("starts");
        assert_eq!(form, KeyForm::Sealed);
        assert!(host.sealed().exists());
        assert!(!host.plain().exists());
    }

    // spec: SEC#secret-key
    #[test]
    fn a_fresh_host_without_a_store_keeps_a_new_key_plain() {
        let host = Host::new();
        let (_, form) = host.start(Found::Absent, false).expect("starts");
        assert_eq!(form, KeyForm::Unsealed);
        assert!(host.plain().exists());
        assert!(!host.sealed().exists());
    }

    // spec: SEC#secret-key
    #[test]
    fn the_opt_out_keeps_the_key_plain_beside_a_store() {
        let host = Host::new();
        let (_, form) = host.start(Found::Store(1), true).expect("starts");
        assert_eq!(form, KeyForm::OptedOut);
        assert!(host.plain().exists());
        assert!(!host.sealed().exists());
    }

    // spec: SEC#sealing
    #[test]
    fn a_sealed_key_opens_again_on_the_same_store() {
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Store(1), false);
        assert_eq!(
            host.opens(Found::Store(1), false, &ciphertext),
            KeyForm::Sealed
        );
    }

    // spec: SEC#changing-form
    #[test]
    fn a_plain_key_is_sealed_when_a_store_is_there() {
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Absent, false);
        assert_eq!(
            host.opens(Found::Store(1), false, &ciphertext),
            KeyForm::Sealed
        );
        assert!(!host.plain().exists(), "the plain key is removed");
        assert_eq!(
            host.opens(Found::Store(1), false, &ciphertext),
            KeyForm::Sealed
        );
    }

    // spec: SEC#changing-form
    #[test]
    fn a_sealed_key_is_unsealed_under_the_opt_out() {
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Store(1), false);
        assert_eq!(
            host.opens(Found::Store(1), true, &ciphertext),
            KeyForm::OptedOut
        );
        assert!(!host.sealed().exists(), "the sealed key is removed");
        // Now plain, it opens with no store at all, as on new hardware.
        assert_eq!(
            host.opens(Found::Absent, true, &ciphertext),
            KeyForm::OptedOut
        );
    }

    // spec: SEC#sealing
    #[test]
    fn a_sealed_key_on_a_host_whose_store_is_gone_stops_startup_naming_the_file() {
        let host = Host::new();
        host.start_and_protect(Found::Store(1), false);
        let err = host
            .start(Found::Absent, false)
            .err()
            .expect("must not start");
        assert!(matches!(&err, Error::UnsealFailed { path, .. } if path == &host.sealed()));
        assert!(err.to_string().contains(SEALED_KEY_FILE), "{err}");
        assert!(err.to_string().contains("no hardware key store"), "{err}");
        assert!(host.sealed().exists(), "the sealed key is kept");
        assert!(!host.plain().exists(), "no fresh key is created");
    }

    // spec: SEC#sealing
    #[test]
    fn a_key_sealed_by_another_store_stops_startup_with_the_reason() {
        let host = Host::new();
        host.start_and_protect(Found::Store(1), false);
        let err = host
            .start(Found::Store(2), false)
            .err()
            .expect("must not start");
        assert!(matches!(&err, Error::UnsealFailed { .. }));
        assert!(err.to_string().contains("sealed by another store"), "{err}");
    }

    // spec: SEC#sealing
    #[test]
    fn an_undetermined_store_stops_startup_naming_the_opt_out() {
        let host = Host::new();
        let err = host
            .start(Found::Undetermined, false)
            .err()
            .expect("must not start");
        assert!(matches!(err, Error::KeyStoreUndetermined { .. }));
        assert!(err.to_string().contains(OPT_OUT), "{err}");
        assert!(err.to_string().contains("the device is busy"), "{err}");
        assert!(!host.plain().exists() && !host.sealed().exists());
    }

    // spec: SEC#sealing
    #[test]
    fn the_opt_out_never_probes_for_a_store_beside_a_plain_key() {
        let host = Host::new();
        let provider = FakeProvider::new(Found::Undetermined);
        let probes = provider.probes.clone();
        let (_, form) =
            Cipher::load_or_create(host.dir.path(), &provider, true, &host.db).expect("starts");
        assert_eq!(form, KeyForm::OptedOut);
        Cipher::load_or_create(host.dir.path(), &provider, true, &host.db).expect("starts again");
        assert_eq!(probes.get(), 0);
    }

    // spec: SEC#sealing
    #[test]
    fn a_store_that_will_not_seal_stops_startup_naming_the_opt_out() {
        let host = Host::new();
        let err = host
            .start(Found::LockedStore(1), false)
            .err()
            .expect("must not start");
        assert!(matches!(err, Error::SealFailed { .. }));
        assert!(err.to_string().contains(OPT_OUT), "{err}");
        assert!(!host.sealed().exists() && !host.plain().exists());
    }

    // spec: SEC#changing-form
    #[test]
    fn a_plain_key_that_cannot_be_sealed_is_kept() {
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Absent, false);
        assert!(matches!(
            host.start(Found::LockedStore(1), false),
            Err(Error::SealFailed { .. })
        ));
        assert_eq!(
            host.opens(Found::Absent, false, &ciphertext),
            KeyForm::Unsealed
        );
    }

    // spec: SEC#changing-form
    #[test]
    fn both_files_holding_the_same_key_settle_to_the_form_called_for() {
        // As an interrupted change of form leaves them.
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Store(1), false);
        let key = FakeStore {
            tag: 1,
            refuse_seal: false,
        }
        .unseal(&std::fs::read(host.sealed()).unwrap())
        .unwrap();
        private_files::write_private_file_durably(&host.plain(), key.expose_secret()).unwrap();

        assert_eq!(
            host.opens(Found::Store(1), false, &ciphertext),
            KeyForm::Sealed
        );
        assert!(!host.plain().exists());
        assert!(host.sealed().exists());
    }

    // spec: SEC#changing-form
    #[test]
    fn both_files_holding_different_keys_stop_startup_naming_both() {
        let host = Host::new();
        host.start_and_protect(Found::Store(1), false);
        private_files::write_private_file_durably(&host.plain(), &[7u8; 32]).unwrap();

        let err = host
            .start(Found::Store(1), false)
            .err()
            .expect("must not start");
        assert!(matches!(err, Error::KeyFilesConflict { .. }));
        let message = err.to_string();
        assert!(message.contains(PLAIN_KEY_FILE) && message.contains(SEALED_KEY_FILE));
        assert!(
            host.plain().exists() && host.sealed().exists(),
            "both are kept"
        );
    }

    // spec: SEC#changing-form
    #[test]
    fn both_files_with_one_unreadable_stop_startup_naming_both() {
        let host = Host::new();
        host.start_and_protect(Found::Store(1), false);
        private_files::write_private_file_durably(&host.plain(), &[7u8; 32]).unwrap();

        // Under the opt-out, the plain key is the one called for, but the
        // sealed one cannot be unsealed to check it holds the same key.
        let err = host
            .start(Found::Absent, true)
            .err()
            .expect("must not start");
        assert!(matches!(err, Error::KeyFilesConflict { .. }), "{err}");
        assert!(
            host.plain().exists() && host.sealed().exists(),
            "both are kept"
        );
    }

    // spec: SEC#changing-form
    #[test]
    fn a_temporary_left_by_an_interrupted_write_is_cleared() {
        let host = Host::new();
        let ciphertext = host.start_and_protect(Found::Absent, false);
        let temporary = private_files::temporary_path(&host.sealed());
        private_files::write_private_file_durably(&temporary, b"half written").unwrap();

        assert_eq!(
            host.opens(Found::Store(1), false, &ciphertext),
            KeyForm::Sealed
        );
        assert!(!temporary.exists());
    }

    // spec: SEC#secret-key
    #[test]
    fn a_missing_key_beside_protected_values_stops_startup_naming_both_files() {
        let host = Host::new();
        host.start_and_protect(Found::Store(1), false);
        std::fs::remove_file(host.sealed()).unwrap();

        let err = host
            .start(Found::Store(1), false)
            .err()
            .expect("must not start");
        assert!(matches!(err, Error::MissingKey { .. }));
        let message = err.to_string();
        assert!(message.contains(PLAIN_KEY_FILE) && message.contains(SEALED_KEY_FILE));
        assert!(
            !host.sealed().exists() && !host.plain().exists(),
            "no fresh key"
        );
    }

    // spec: INFRA#file-permissions
    #[cfg(unix)]
    #[test]
    fn key_files_are_created_private() {
        use std::os::unix::fs::PermissionsExt;
        for (found, path) in [
            (Found::Absent, PLAIN_KEY_FILE),
            (Found::Store(1), SEALED_KEY_FILE),
        ] {
            let host = Host::new();
            host.start(found, false).expect("starts");
            let mode = host
                .dir
                .path()
                .join(path)
                .metadata()
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{path}");
        }
    }

    // spec: INFRA#file-permissions
    #[cfg(unix)]
    #[test]
    fn key_creation_does_not_follow_a_planted_symlink() {
        let host = Host::new();
        let target = host.dir.path().join("elsewhere");
        std::os::unix::fs::symlink(&target, host.plain()).unwrap();
        assert!(host.start(Found::Absent, false).is_err());
        assert!(
            !target.exists(),
            "the key must not be written through the link"
        );
    }

    // spec: INFRA#file-permissions
    #[cfg(unix)]
    #[test]
    fn a_key_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        for (found, path) in [
            (Found::Absent, PLAIN_KEY_FILE),
            (Found::Store(1), SEALED_KEY_FILE),
        ] {
            let host = Host::new();
            host.start(found, false).expect("starts");
            let path = host.dir.path().join(path);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                matches!(
                    host.start(found, false),
                    Err(Error::InsecurePermissions { .. })
                ),
                "{}",
                path.display()
            );
        }
    }

    // spec: MIDN#identity-keys
    #[test]
    fn a_key_that_must_not_be_made_anew_is_reported_missing_or_unreadable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let files = KeyFiles::new(dir.path(), "identity.key");
        let load = |found| files.load(&FakeProvider::new(found), false);
        assert!(matches!(load(Found::Store(1)), Err(Error::NoKey { .. })));
        assert!(!files.plain.exists() && !files.sealed.exists());

        files
            .load_or_else(&FakeProvider::new(Found::Store(1)), false, || {
                Ok(key_from(&[9; 32]).unwrap())
            })
            .expect("keeps the key given");
        assert!(matches!(
            load(Found::Store(2)),
            Err(Error::UnsealFailed { .. })
        ));
        assert!(files.sealed.exists(), "the sealed key is kept");
        assert!(!files.plain.exists());
    }

    // spec: MIDN#identity-keys
    #[test]
    fn any_key_keeps_its_bytes_through_each_change_of_form() {
        let dir = tempfile::tempdir().expect("tempdir");
        let files = KeyFiles::new(dir.path(), "identity.key");
        let given = || Ok(key_from(&[9; 32]).unwrap());
        for (found, opted_out, expected) in [
            (Found::Absent, false, KeyForm::Unsealed),
            (Found::Store(1), false, KeyForm::Sealed),
            (Found::Store(1), true, KeyForm::OptedOut),
            (Found::Store(2), false, KeyForm::Sealed),
        ] {
            let provider = FakeProvider::new(found);
            let (key, form) = files.load_or_else(&provider, opted_out, given).unwrap();
            assert_eq!((key.expose_secret(), form), (&[9; 32], expected));
            let (again, _) = files.load(&provider, opted_out).unwrap();
            assert_eq!(again.expose_secret(), &[9; 32]);
            assert_eq!(files.sealed.exists(), form == KeyForm::Sealed);
            assert_ne!(files.plain.exists(), files.sealed.exists());
        }
        // The secret key beside it is another key altogether.
        assert!(!dir.path().join(PLAIN_KEY_FILE).exists());
    }
}
