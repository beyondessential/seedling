//! Identity keys and mesh keys, and the algorithms they are of.

use std::{fmt, sync::Arc};

use aws_lc_rs::{
    digest,
    signature::{
        ECDSA_P384_SHA384_ASN1, KeyPair as _, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair,
        UnparsedPublicKey, VerificationAlgorithm,
    },
};
use rand::Rng;
use rustls::{
    SignatureScheme,
    crypto::aws_lc_rs::default_provider,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
use snafu::Snafu;
use x509_parser::{prelude::FromDer, x509::SubjectPublicKeyInfo};
use zeroize::Zeroizing;

use crate::id::NodeId;

/// What a key is for, which decides the algorithms it can be of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    Identity,
    Mesh,
}

/// A signature algorithm, ordered with the strongest greatest.
// spec: MWIR#algorithms
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Algorithm {
    /// Not one a node can use, and weaker than any that is. Tests need two
    /// algorithms for mesh keys to show which is chosen.
    #[cfg(test)]
    EcdsaP256,
    EcdsaP384,
    MlDsa65,
}

impl Algorithm {
    const ALL: &[Self] = &[
        Self::MlDsa65,
        Self::EcdsaP384,
        #[cfg(test)]
        Self::EcdsaP256,
    ];

    pub const fn scheme(self) -> SignatureScheme {
        match self {
            // spec: MWIR#algorithms
            Self::MlDsa65 => SignatureScheme::ML_DSA_65,
            Self::EcdsaP384 => SignatureScheme::ECDSA_NISTP384_SHA384,
            #[cfg(test)]
            Self::EcdsaP256 => SignatureScheme::ECDSA_NISTP256_SHA256,
        }
    }

    pub fn from_scheme(scheme: SignatureScheme) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|algorithm| algorithm.scheme() == scheme)
    }

    const fn usage(self) -> Usage {
        match self {
            Self::MlDsa65 => Usage::Identity,
            Self::EcdsaP384 => Usage::Mesh,
            #[cfg(test)]
            Self::EcdsaP256 => Usage::Mesh,
        }
    }

    /// Everything in a SubjectPublicKeyInfo ahead of the key itself, and the
    /// length of the key. Both are fixed for each of these algorithms, so a key
    /// has one encoding and comparing is enough to hold it to that.
    // spec: MWIR#keys-and-identifiers
    const fn encoding(self) -> (&'static [u8], usize) {
        match self {
            Self::MlDsa65 => (
                b"\x30\x82\x07\xb2\x30\x0b\x06\x09\x60\x86\x48\x01\x65\x03\x04\x03\x12\
                  \x03\x82\x07\xa1\x00",
                1952,
            ),
            // The last byte is the first of the key, which marks its point as
            // uncompressed.
            Self::EcdsaP384 => (
                b"\x30\x76\x30\x10\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x05\x2b\x81\
                  \x04\x00\x22\x03\x62\x00\x04",
                96,
            ),
            #[cfg(test)]
            Self::EcdsaP256 => (
                b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\
                  \x48\xce\x3d\x03\x01\x07\x03\x42\x00\x04",
                64,
            ),
        }
    }

    fn verification(self) -> &'static dyn VerificationAlgorithm {
        match self {
            Self::MlDsa65 => &ML_DSA_65,
            Self::EcdsaP384 => &ECDSA_P384_SHA384_ASN1,
            #[cfg(test)]
            Self::EcdsaP256 => &aws_lc_rs::signature::ECDSA_P256_SHA256_ASN1,
        }
    }

    fn certificate_algorithm(self) -> Option<&'static rcgen::SignatureAlgorithm> {
        match self {
            Self::MlDsa65 => None,
            Self::EcdsaP384 => Some(&rcgen::PKCS_ECDSA_P384_SHA384),
            #[cfg(test)]
            Self::EcdsaP256 => Some(&rcgen::PKCS_ECDSA_P256_SHA256),
        }
    }
}

/// The algorithms a node accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    pub mesh: Vec<Algorithm>,
    pub identity: Vec<Algorithm>,
}

impl Default for Accepted {
    fn default() -> Self {
        Self {
            mesh: vec![Algorithm::EcdsaP384],
            identity: vec![Algorithm::MlDsa65],
        }
    }
}

/// The strongest algorithm in both lists.
// spec: MIDN#algorithm-changes
pub(crate) fn strongest(ours: &[Algorithm], theirs: &[Algorithm]) -> Option<Algorithm> {
    ours.iter()
        .copied()
        .filter(|algorithm| theirs.contains(algorithm))
        .max()
}

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display("not a public key of an algorithm known here, in its one encoding"))]
pub struct PublicKeyError;

/// A public key, held as its SubjectPublicKeyInfo.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    algorithm: Algorithm,
    encoded: Arc<[u8]>,
}

impl PublicKey {
    pub fn decode(usage: Usage, encoded: &[u8]) -> Result<Self, PublicKeyError> {
        // spec: MWIR#keys-and-identifiers
        let algorithm = Algorithm::ALL
            .iter()
            .copied()
            .filter(|algorithm| algorithm.usage() == usage)
            .find(|algorithm| {
                let (prefix, len) = algorithm.encoding();
                encoded.len() == prefix.len() + len && encoded.starts_with(prefix)
            })
            .ok_or(PublicKeyError)?;
        Ok(Self {
            algorithm,
            encoded: encoded.into(),
        })
    }

    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    pub fn encoded(&self) -> &[u8] {
        &self.encoded
    }

    /// The node ID of the node this is the identity key of.
    // spec: MWIR#keys-and-identifiers
    // spec: MIDN#node-id
    pub fn node_id(&self) -> NodeId {
        node_id_of(&self.encoded)
    }

    pub(crate) fn verifies(&self, message: &[u8], signature: &[u8]) -> bool {
        // An elliptic curve key keeps the last byte of the prefix, the marker
        // of an uncompressed point.
        let (prefix, _) = self.algorithm.encoding();
        let start = match self.algorithm.usage() {
            Usage::Identity => prefix.len(),
            Usage::Mesh => prefix.len() - 1,
        };
        UnparsedPublicKey::new(self.algorithm.verification(), &self.encoded[start..])
            .verify(message, signature)
            .is_ok()
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({:?}, {})", self.algorithm, self.node_id())
    }
}

/// The longest key of an algorithm not known here that is kept.
// spec: MWIR#unknown-kinds
// spec: MWIR#statement-streams
pub(crate) const MAX_KEY: usize = 4_096;

/// The identity key that a statement comes with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignerKey {
    Known(PublicKey),
    /// One of an algorithm not known here, so that nothing can be checked by it.
    // spec: MWIR#unknown-kinds
    Unknown(Arc<[u8]>),
}

impl SignerKey {
    /// Nothing where it is no key, or one too long to keep.
    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        if let Ok(key) = PublicKey::decode(Usage::Identity, encoded) {
            return Some(Self::Known(key));
        }
        (encoded.len() <= MAX_KEY && is_of_unknown_algorithm(encoded))
            .then(|| Self::Unknown(encoded.into()))
    }

    pub fn encoded(&self) -> &[u8] {
        match self {
            Self::Known(key) => key.encoded(),
            Self::Unknown(encoded) => encoded,
        }
    }

    pub fn node_id(&self) -> NodeId {
        node_id_of(self.encoded())
    }
}

impl From<PublicKey> for SignerKey {
    fn from(key: PublicKey) -> Self {
        Self::Known(key)
    }
}

/// The node ID of whoever has this as its public identity key.
// spec: MWIR#keys-and-identifiers
pub(crate) fn node_id_of(key: &[u8]) -> NodeId {
    let digest = digest::digest(&digest::SHA256, key);
    NodeId::from_bytes(digest.as_ref().try_into().expect("SHA-256 gives 32 bytes"))
}

/// Whether this is a SubjectPublicKeyInfo of an algorithm that isn't any of
/// those here. One that is, and isn't in its one encoding, is no key at all.
// spec: MWIR#keys-and-identifiers
pub(crate) fn is_of_unknown_algorithm(encoded: &[u8]) -> bool {
    let Ok((rest, key)) = SubjectPublicKeyInfo::from_der(encoded) else {
        return false;
    };
    let named = |key: &SubjectPublicKeyInfo<'_>| {
        let parameters = key.algorithm.parameters.as_ref();
        let curve = parameters.and_then(|given| given.as_oid().ok());
        (
            key.algorithm.algorithm.to_id_string(),
            curve.map(|curve| curve.to_id_string()),
        )
    };
    let (algorithm, curve) = named(&key);
    let is_known =
        algorithm == ML_DSA_65_OID || algorithm == EC_OID && curve.as_deref() == Some(P384_OID);
    rest.is_empty() && !is_known
}

const ML_DSA_65_OID: &str = "2.16.840.1.101.3.4.3.18";
const EC_OID: &str = "1.2.840.10045.2.1";
const P384_OID: &str = "1.3.132.0.34";

/// What an identity key is made from, and the one thing to keep of it.
pub type IdentitySeed = Zeroizing<[u8; 32]>;

pub fn generate_identity_seed() -> IdentitySeed {
    let mut seed = Zeroizing::new([0; 32]);
    rand::rng().fill_bytes(&mut *seed);
    seed
}

/// The long-lived key pair that a node is. It only signs statements.
// spec: MIDN#identity-keys
pub struct IdentityKey {
    pair: PqdsaKeyPair,
    public: PublicKey,
    node_id: NodeId,
}

impl IdentityKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let pair = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, seed)
            .expect("any 32 bytes are the seed of an ML-DSA-65 key");
        let (prefix, _) = Algorithm::MlDsa65.encoding();
        let public = PublicKey {
            algorithm: Algorithm::MlDsa65,
            encoded: [prefix, pair.public_key().as_ref()].concat().into(),
        };
        let node_id = public.node_id();
        Self {
            pair,
            public,
            node_id,
        }
    }

    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    pub fn public(&self) -> &PublicKey {
        &self.public
    }

    // spec: MWIR#algorithms
    pub(crate) fn sign(&self, message: &[u8]) -> Vec<u8> {
        let mut signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
        let len = self
            .pair
            .sign(message, &mut signature)
            .expect("ML-DSA signs any message");
        signature.truncate(len);
        signature
    }
}

impl fmt::Debug for IdentityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdentityKey({})", self.node_id)
    }
}

/// A short-lived key pair that a node secures connections with.
// spec: MIDN#mesh-keys
pub(crate) struct MeshKey {
    pub(crate) pair: rcgen::KeyPair,
    pub(crate) public: PublicKey,
    pub(crate) signing: Arc<dyn rustls::sign::SigningKey>,
}

impl MeshKey {
    pub(crate) fn generate(algorithm: Algorithm) -> Self {
        let pair = rcgen::KeyPair::generate_for(
            algorithm
                .certificate_algorithm()
                .expect("an algorithm for mesh keys"),
        )
        .expect("generating a key fails only without randomness");
        let public = PublicKey::decode(
            Usage::Mesh,
            &rcgen::PublicKeyData::subject_public_key_info(&pair),
        )
        .expect("generated keys are in the one encoding");
        let signing = default_provider()
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                pair.serialize_der(),
            )))
            .expect("a key just generated loads");
        Self {
            pair,
            public,
            signing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::identity;

    // spec: MIDN#identity-keys
    #[test]
    fn a_seed_always_makes_the_same_identity() {
        assert_eq!(identity(1).node_id(), identity(1).node_id());
        assert_ne!(identity(1).node_id(), identity(2).node_id());
    }

    // spec: MWIR#algorithms
    #[test]
    fn an_identity_key_signs_what_it_verifies() {
        let key = identity(1);
        let signature = key.sign(b"message");
        assert!(key.public().verifies(b"message", &signature));
        assert!(!key.public().verifies(b"another", &signature));
        assert!(!identity(2).public().verifies(b"message", &signature));
    }

    // spec: MWIR#keys-and-identifiers
    #[test]
    fn a_public_key_has_one_encoding() {
        for (usage, encoded) in [
            (Usage::Identity, identity(1).public().encoded().to_vec()),
            (
                Usage::Mesh,
                MeshKey::generate(Algorithm::EcdsaP384)
                    .public
                    .encoded()
                    .to_vec(),
            ),
        ] {
            assert_eq!(
                PublicKey::decode(usage, &encoded).unwrap().encoded(),
                encoded
            );
            let other = match usage {
                Usage::Identity => Usage::Mesh,
                Usage::Mesh => Usage::Identity,
            };
            assert_eq!(PublicKey::decode(other, &encoded), Err(PublicKeyError));

            let mut longer = encoded.clone();
            longer.push(0);
            assert_eq!(PublicKey::decode(usage, &longer), Err(PublicKeyError));
            assert_eq!(
                PublicKey::decode(usage, &encoded[..encoded.len() - 1]),
                Err(PublicKeyError)
            );
            let mut altered = encoded.clone();
            altered[5] ^= 1;
            assert_eq!(PublicKey::decode(usage, &altered), Err(PublicKeyError));
        }
    }

    // spec: MWIR#keys-and-identifiers
    #[test]
    fn a_compressed_point_is_refused() {
        let encoded = MeshKey::generate(Algorithm::EcdsaP384);
        let encoded = encoded.public.encoded();
        let mut compressed = b"\x30\x46\x30\x10\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x05\x2b\x81\x04\x00\x22\x03\x32\x00".to_vec();
        compressed.push(2 + (encoded.last().unwrap() & 1));
        compressed.extend_from_slice(&encoded[24..72]);
        assert_eq!(
            PublicKey::decode(Usage::Mesh, &compressed),
            Err(PublicKeyError)
        );
    }

    // spec: MWIR#algorithms
    // spec: MIDN#algorithm-changes
    #[test]
    fn the_strongest_shared_algorithm_is_chosen_whatever_the_order() {
        use Algorithm::{EcdsaP256, EcdsaP384};
        assert_eq!(
            strongest(&[EcdsaP256, EcdsaP384], &[EcdsaP384, EcdsaP256]),
            Some(EcdsaP384)
        );
        assert_eq!(
            strongest(&[EcdsaP256, EcdsaP384], &[EcdsaP256]),
            Some(EcdsaP256)
        );
        assert_eq!(strongest(&[EcdsaP384], &[EcdsaP256]), None);
    }

    // spec: MIDN#identity-keys
    #[test]
    fn a_key_stays_out_of_debug_output() {
        let key = identity(1);
        assert_eq!(
            format!("{key:?}"),
            format!("IdentityKey({})", key.node_id())
        );
    }
}
