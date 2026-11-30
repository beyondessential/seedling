//! The host's TPM as the hardware key store the secret key is sealed to.
//!
//! The key is sealed as a keyed-hash data object under a primary storage key
//! re-derived from the owner hierarchy on every use, with an empty
//! authorisation and no policy, so no PCR, and so no boot state, bears on
//! whether it unseals. The object is fixed to the TPM and its parent, so it
//! loads under that TPM's storage key alone.

use std::{
    io,
    path::{Path, PathBuf},
    str::FromStr,
};

use secrecy::SecretSlice;
use seedling_core::runtime::secrets::key_file::{
    KeyStore, KeyStoreError, KeyStoreProbe, KeyStoreProvider,
};
use tss_esapi::{
    Context, TctiNameConf,
    attributes::ObjectAttributesBuilder,
    handles::KeyHandle,
    interface_types::{
        algorithm::{HashingAlgorithm, PublicAlgorithm},
        ecc::EccCurve,
        resource_handles::Hierarchy,
    },
    structures::{
        EccPoint, KeyedHashScheme, Private, Public, PublicBuilder, PublicEccParametersBuilder,
        PublicKeyedHashParameters, SensitiveData, SymmetricDefinitionObject,
    },
    tcti_ldr::DeviceConfig,
    traits::{Marshall, UnMarshall},
};

/// The kernel's resource manager, preferred because it shares the TPM with
/// anything else on the host that speaks to it.
const RESOURCE_MANAGER: &str = "/dev/tpmrm0";

/// The raw TPM device, used where no resource manager is present.
const RAW_DEVICE: &str = "/dev/tpm0";

/// Where the kernel reports the TPM's major version.
const VERSION_MAJOR: &str = "/sys/class/tpm/tpm0/tpm_version_major";

/// The host's TPM, as the platform's [`KeyStoreProvider`].
// spec: LINUX#secret-key-sealing
pub struct Tpm;

impl KeyStoreProvider for Tpm {
    fn opt_out(&self) -> &'static str {
        "--without-tpm"
    }

    fn probe(&self) -> KeyStoreProbe {
        probe_at(
            &[Path::new(RESOURCE_MANAGER), Path::new(RAW_DEVICE)],
            Path::new(VERSION_MAJOR),
        )
    }
}

/// The host has a hardware key store when the kernel exposes a TPM 2.0 at
/// one of `devices`. A device that cannot be looked at, or a version that
/// cannot be read, leaves it undetermined rather than absent.
// spec: LINUX#secret-key-sealing
fn probe_at(devices: &[&Path], version_major: &Path) -> KeyStoreProbe {
    let mut found = None;
    for device in devices {
        match std::fs::metadata(device) {
            Ok(_) => {
                found = Some(device.to_path_buf());
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return KeyStoreProbe::Undetermined(format!("{}: {e}", device.display())),
        }
    }
    let Some(device) = found else {
        return KeyStoreProbe::Absent;
    };
    match std::fs::read_to_string(version_major) {
        Ok(version) if version.trim() == "2" => match TpmKeyStore::device(device) {
            Ok(store) => KeyStoreProbe::Present(Box::new(store)),
            Err(reason) => KeyStoreProbe::Undetermined(reason.to_string()),
        },
        Ok(_) => KeyStoreProbe::Absent,
        Err(e) => KeyStoreProbe::Undetermined(format!(
            "cannot read the TPM's version from {}: {e}",
            version_major.display()
        )),
    }
}

/// A TPM, reached through the TPM stack's transmission interface.
struct TpmKeyStore {
    tcti: TctiNameConf,
    /// The device node behind `tcti`, where it is one, opened before the
    /// stack is, since the stack reports a node it cannot open with no reason.
    device: Option<PathBuf>,
}

impl TpmKeyStore {
    fn device(path: PathBuf) -> Result<Self, KeyStoreError> {
        let config = DeviceConfig::from_str(&path.to_string_lossy())
            .map_err(|e| failed(&format!("naming the TPM device {}", path.display()), e))?;
        Ok(Self {
            tcti: TctiNameConf::Device(config),
            device: Some(path),
        })
    }

    fn context(&self) -> Result<Context, KeyStoreError> {
        if let Some(path) = &self.device {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .map_err(|e| failed(&format!("opening {}", path.display()), e))?;
        }
        Context::new(self.tcti.clone()).map_err(|e| failed("opening the TPM", e))
    }

    /// Run `f` with the primary storage key loaded, flushing it afterwards
    /// whether or not `f` succeeded, so repeated starts do not exhaust the
    /// TPM's object slots.
    fn with_primary<T>(
        &self,
        f: impl FnOnce(&mut Context, KeyHandle) -> Result<T, KeyStoreError>,
    ) -> Result<T, KeyStoreError> {
        let mut context = self.context()?;
        let primary = context
            .execute_with_nullauth_session(|ctx| {
                ctx.create_primary(
                    Hierarchy::Owner,
                    storage_key_template()?,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .map_err(|e| failed("creating the storage key", e))?
            .key_handle;
        let result = f(&mut context, primary);
        let flushed = context.flush_context(primary.into());
        let value = result?;
        flushed.map_err(|e| failed("releasing the storage key", e))?;
        Ok(value)
    }
}

impl KeyStore for TpmKeyStore {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        let data =
            SensitiveData::try_from(key.to_vec()).map_err(|e| failed("taking the key", e))?;
        let sealed = self.with_primary(|ctx, primary| {
            ctx.execute_with_nullauth_session(|ctx| {
                ctx.create(
                    primary,
                    sealed_object_template()?,
                    None,
                    Some(data),
                    None,
                    None,
                )
            })
            .map_err(|e| failed("sealing the key", e))
        })?;
        let public = sealed
            .out_public
            .marshall()
            .map_err(|e| failed("encoding the sealed key", e))?;
        Ok(Envelope {
            public,
            private: sealed.out_private.value().to_vec(),
        }
        .encode())
    }

    fn unseal(&self, sealed: &[u8]) -> Result<SecretSlice<u8>, KeyStoreError> {
        let envelope = Envelope::decode(sealed)?;
        let public = Public::unmarshall(&envelope.public)
            .map_err(|e| failed("decoding the sealed key", e))?;
        let private = Private::try_from(envelope.private)
            .map_err(|e| failed("decoding the sealed key", e))?;
        self.with_primary(|ctx, primary| {
            let object = ctx
                .execute_with_nullauth_session(|ctx| ctx.load(primary, private, public))
                .map_err(|e| failed("loading the sealed key", e))?;
            let unsealed = ctx
                .execute_with_nullauth_session(|ctx| ctx.unseal(object.into()))
                .map_err(|e| failed("unsealing the key", e));
            let flushed = ctx.flush_context(object.into());
            let data = unsealed?;
            flushed.map_err(|e| failed("releasing the sealed key", e))?;
            Ok(data.value().to_vec().into())
        })
    }
}

fn failed(what: &str, error: impl std::fmt::Display) -> KeyStoreError {
    format!("{what}: {error}").into()
}

/// The storage key the sealed key is created under: the TCG's ECC P-256
/// storage root key template, so the same TPM derives the same key on every
/// start without it being kept anywhere.
fn storage_key_template() -> tss_esapi::Result<Public> {
    let attributes = ObjectAttributesBuilder::new()
        .with_fixed_tpm(true)
        .with_fixed_parent(true)
        .with_sensitive_data_origin(true)
        .with_user_with_auth(true)
        .with_no_da(true)
        .with_restricted(true)
        .with_decrypt(true)
        .build()?;
    PublicBuilder::new()
        .with_public_algorithm(PublicAlgorithm::Ecc)
        .with_name_hashing_algorithm(HashingAlgorithm::Sha256)
        .with_object_attributes(attributes)
        .with_ecc_parameters(
            PublicEccParametersBuilder::new_restricted_decryption_key(
                SymmetricDefinitionObject::AES_128_CFB,
                EccCurve::NistP256,
            )
            .build()?,
        )
        .with_ecc_unique_identifier(EccPoint::default())
        .build()
}

/// The sealed key itself: data the TPM holds and returns only to whoever
/// loads it under the same storage key, with an empty authorisation and no
/// policy, exempt from dictionary-attack lockout.
// spec: LINUX#secret-key-sealing
fn sealed_object_template() -> tss_esapi::Result<Public> {
    let attributes = ObjectAttributesBuilder::new()
        .with_fixed_tpm(true)
        .with_fixed_parent(true)
        .with_user_with_auth(true)
        .with_no_da(true)
        .build()?;
    PublicBuilder::new()
        .with_public_algorithm(PublicAlgorithm::KeyedHash)
        .with_name_hashing_algorithm(HashingAlgorithm::Sha256)
        .with_object_attributes(attributes)
        .with_keyed_hash_parameters(PublicKeyedHashParameters::new(KeyedHashScheme::Null))
        .with_keyed_hash_unique_identifier(Default::default())
        .build()
}

/// The sealed key file's contents: a tag naming the format and its version,
/// then the sealed object's public and private areas, each preceded by its
/// length as two big-endian bytes.
#[derive(Debug, PartialEq, Eq)]
struct Envelope {
    public: Vec<u8>,
    private: Vec<u8>,
}

impl Envelope {
    const TAG: &[u8] = b"seedling-tpm-sealed-key\0\x01";

    fn encode(&self) -> Vec<u8> {
        let mut out = Self::TAG.to_vec();
        for part in [&self.public, &self.private] {
            let length = u16::try_from(part.len()).expect("a TPM area fits in two bytes");
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(part);
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self, KeyStoreError> {
        let mut rest = bytes
            .strip_prefix(Self::TAG)
            .ok_or("the file is not a key sealed to a TPM by this version of Seedling")?;
        let mut part = || -> Result<Vec<u8>, KeyStoreError> {
            let (length, tail) = rest
                .split_first_chunk::<2>()
                .ok_or("the sealed key is cut short")?;
            let length = usize::from(u16::from_be_bytes(*length));
            if tail.len() < length {
                return Err("the sealed key is cut short".into());
            }
            let (part, tail) = tail.split_at(length);
            rest = tail;
            Ok(part.to_vec())
        };
        let public = part()?;
        let private = part()?;
        if !rest.is_empty() {
            return Err("the sealed key has trailing data".into());
        }
        Ok(Self { public, private })
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn an_envelope_round_trips() {
        let envelope = Envelope {
            public: vec![1, 2, 3],
            private: vec![4; 300],
        };
        assert_eq!(Envelope::decode(&envelope.encode()).unwrap(), envelope);
    }

    #[test]
    fn an_envelope_of_another_format_or_version_is_refused() {
        let mut bytes = Envelope {
            public: vec![1],
            private: vec![2],
        }
        .encode();
        let version = Envelope::TAG.len() - 1;
        bytes[version] = 2;
        assert!(Envelope::decode(&bytes).is_err());
        assert!(
            Envelope::decode(&[0u8; 32]).is_err(),
            "a plain key is not an envelope"
        );
    }

    #[test]
    fn a_cut_short_or_padded_envelope_is_refused() {
        let bytes = Envelope {
            public: vec![1, 2],
            private: vec![3, 4],
        }
        .encode();
        assert!(Envelope::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(Envelope::decode(&[bytes.as_slice(), &[0]].concat()).is_err());
    }

    // spec: LINUX#secret-key-sealing
    #[test]
    fn no_device_node_is_no_key_store() {
        let dir = tempfile::tempdir().unwrap();
        let probe = probe_at(&[&dir.path().join("tpmrm0")], &dir.path().join("version"));
        assert!(matches!(probe, KeyStoreProbe::Absent));
    }

    // spec: LINUX#secret-key-sealing
    #[test]
    fn a_tpm_of_another_version_is_no_key_store() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("version");
        std::fs::write(&version, "1\n").unwrap();
        let probe = probe_at(&[Path::new("/dev/null")], &version);
        assert!(matches!(probe, KeyStoreProbe::Absent));
    }

    // spec: LINUX#secret-key-sealing
    #[test]
    fn a_tpm_2_is_a_key_store() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("version");
        std::fs::write(&version, "2\n").unwrap();
        let probe = probe_at(&[Path::new("/dev/null")], &version);
        assert!(matches!(probe, KeyStoreProbe::Present(_)));
    }

    #[test]
    fn an_unreadable_version_leaves_the_key_store_undetermined() {
        let dir = tempfile::tempdir().unwrap();
        let probe = probe_at(&[Path::new("/dev/null")], &dir.path().join("missing"));
        assert!(matches!(probe, KeyStoreProbe::Undetermined(_)));
    }

    /// Seals and unseals against a TPM simulator, which the test does not
    /// start. Run swtpm, then the test, naming another TCTI in
    /// `SEEDLING_TEST_TCTI` if the simulator is not on port 2321:
    ///
    /// ```text
    /// swtpm socket --tpm2 --tpmstate dir=$(mktemp -d) \
    ///     --server type=tcp,port=2321 --ctrl type=tcp,port=2322 --flags startup-clear &
    /// cargo test -p seedling-linux tpm -- --ignored
    /// ```
    #[test]
    #[ignore = "needs a TPM simulator; see the doc comment"]
    fn seals_and_unseals_against_a_simulator() {
        let tcti = std::env::var("SEEDLING_TEST_TCTI").unwrap_or_else(|_| "swtpm:port=2321".into());
        let store = TpmKeyStore {
            tcti: TctiNameConf::from_str(&tcti).expect("a TCTI"),
            device: None,
        };

        let key = [7u8; 32];
        let sealed = store.seal(&key).expect("seals");
        assert!(
            !sealed.windows(key.len()).any(|w| w == key),
            "the key is not stored in the clear"
        );
        let unsealed = store.unseal(&sealed).expect("unseals");
        assert_eq!(unsealed.expose_secret(), &key);

        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert!(store.unseal(&tampered).is_err());
    }
}
