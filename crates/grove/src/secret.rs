//! Stealth secrets, and what is derived from them.

use std::fmt;

use aws_lc_rs::{
    cipher::{AES_128, EncryptingKey, UnboundCipherKey},
    hkdf,
};
use noq::ConnectionId;
use rand::Rng;
use zeroize::ZeroizeOnDrop;

use crate::id::NodeId;

/// How long the connection ID is that opens a connection, and what it is made
/// of.
// spec: MWIR#first-packets
pub(crate) const OPENING_ID: usize = RANDOM + MARK + NODE_TAG;
const RANDOM: usize = 8;
const MARK: usize = 4;
const NODE_TAG: usize = 8;

/// The key every node of a mesh shares, without which a node gives no sign of
/// being there.
///
/// It orders byte by byte, which is how two secrets with the same number are
/// settled.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, ZeroizeOnDrop)]
pub struct StealthSecret([u8; StealthSecret::LEN]);

impl StealthSecret {
    pub const LEN: usize = 32;

    pub fn generate() -> Self {
        let mut bytes = [0; Self::LEN];
        rand::rng().fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    // spec: MWIR#keys-derived-from-a-stealth-secret
    pub fn id(&self) -> SecretId {
        SecretId(self.derive(&[b"grove secret id"]))
    }

    /// The connection ID to protect initial packets with, in place of the one
    /// they carry.
    // spec: MWIR#keys-derived-from-a-stealth-secret
    pub(crate) fn initial_connection_id(&self, chosen: &[u8]) -> ConnectionId {
        ConnectionId::new(&self.derive::<20>(&[b"grove initial", chosen]))
    }

    /// A connection ID to open a connection with. It tells `node`, and nobody
    /// without the secret, that the connection is for it.
    // spec: MWIR#first-packets
    pub(crate) fn connection_id_for(&self, node: Option<NodeId>) -> ConnectionId {
        let mut random = [0; RANDOM];
        rand::rng().fill_bytes(&mut random);
        let tag = match node {
            Some(node) => self.node_tag(node, &random),
            None => {
                let mut tag = [0; NODE_TAG];
                rand::rng().fill_bytes(&mut tag);
                tag
            }
        };
        ConnectionId::new(&self.secret_mark().connection_id(random, tag))
    }

    /// Whether `id` was made by [`Self::connection_id_for`] for `node`.
    // spec: MWIR#first-packets
    pub(crate) fn connection_id_is_for(&self, id: &[u8; OPENING_ID], node: NodeId) -> bool {
        self.node_tag(node, &id[..RANDOM]) == id[RANDOM + MARK..]
    }

    // spec: MWIR#keys-derived-from-a-stealth-secret
    fn node_tag(&self, node: NodeId, random: &[u8]) -> [u8; NODE_TAG] {
        self.derive(&[b"grove node", node.as_bytes(), random])
    }

    /// What makes the marks of this secret, which is dear to make and cheap to
    /// use.
    // spec: MWIR#keys-derived-from-a-stealth-secret
    pub(crate) fn secret_mark(&self) -> SecretMark {
        let key = self.derive::<16>(&[b"grove secret mark"]);
        let key = UnboundCipherKey::new(&AES_128, &key).and_then(EncryptingKey::ecb);
        SecretMark(key.expect("a key of the length that AES-128 takes"))
    }

    // spec: MWIR#keys-derived-from-a-stealth-secret
    pub(crate) fn beacon_key(&self) -> [u8; 32] {
        self.derive(&[b"grove beacon"])
    }

    fn derive<const N: usize>(&self, info: &[&[u8]]) -> [u8; N] {
        struct Length(usize);
        impl hkdf::KeyType for Length {
            fn len(&self) -> usize {
                self.0
            }
        }

        let mut out = [0; N];
        hkdf::Salt::new(hkdf::HKDF_SHA256, &[])
            .extract(&self.0)
            .expand(info, Length(N))
            .and_then(|okm| okm.fill(&mut out))
            .expect("a length HKDF can give");
        out
    }
}

impl fmt::Debug for StealthSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StealthSecret(..)")
    }
}

/// Names a stealth secret without disclosing it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SecretId([u8; SecretId::LEN]);

impl fmt::Debug for SecretId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretId(")?;
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))?;
        f.write_str(")")
    }
}

impl SecretId {
    pub const LEN: usize = 16;

    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }
}

/// Tells cheaply whether a connection is being opened under one stealth secret,
/// for one that has many to tell apart.
#[derive(Debug)]
pub(crate) struct SecretMark(EncryptingKey);

impl SecretMark {
    // spec: MWIR#keys-derived-from-a-stealth-secret
    fn over(&self, random: &[u8; RANDOM]) -> [u8; MARK] {
        let mut block = [0; 16];
        block[..RANDOM].copy_from_slice(random);
        self.0
            .encrypt(&mut block)
            .expect("one whole block encrypts");
        *block.first_chunk().expect("longer than a mark")
    }

    pub(crate) fn is_on(&self, id: &[u8; OPENING_ID]) -> bool {
        let random = id.first_chunk().expect("longer than its start");
        id[RANDOM..][..MARK] == self.over(random)
    }

    pub(crate) fn connection_id(
        &self,
        random: [u8; RANDOM],
        tag: [u8; NODE_TAG],
    ) -> [u8; OPENING_ID] {
        let mut id = [0; OPENING_ID];
        id[..RANDOM].copy_from_slice(&random);
        id[RANDOM..][..MARK].copy_from_slice(&self.over(&random));
        id[RANDOM + MARK..].copy_from_slice(&tag);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> StealthSecret {
        StealthSecret::from_bytes(std::array::from_fn(|i| i as u8))
    }

    fn hex(bytes: &[u8]) -> String {
        hex::encode(bytes)
    }

    // The expected values come from an HKDF written over Python's hmac module,
    // and the secret ID from `openssl kdf` as well. The mark is encrypted by
    // `openssl enc`.
    // spec: MWIR#keys-derived-from-a-stealth-secret
    #[test]
    fn derived_values_match_those_of_another_implementation() {
        let chosen: [u8; 20] = std::array::from_fn(|i| 0x40 + i as u8);
        assert_eq!(
            hex(&secret().initial_connection_id(&chosen)),
            "1ad9fe420a2478c1d5c903c7f7e8e308ac37cf06"
        );
        assert_eq!(
            hex(secret().id().as_bytes()),
            "ba89e2a1869a9a91f9ccaa620145d514"
        );
        let node = NodeId::from_bytes(std::array::from_fn(|i| 0x80 + i as u8));
        let random: [u8; 8] = std::array::from_fn(|i| 0x60 + i as u8);
        assert_eq!(hex(&secret().node_tag(node, &random)), "f891a7708ee06933");
        assert_eq!(hex(&secret().secret_mark().over(&random)), "9070f2b5");
    }

    // spec: MWIR#first-packets
    #[test]
    fn a_connection_id_is_for_one_node_under_one_secret() {
        let node = NodeId::from_bytes([1; 32]);
        let other = StealthSecret::generate();
        let made = |node| -> [u8; OPENING_ID] {
            let id = secret().connection_id_for(node);
            (*id).try_into().expect("20 bytes")
        };
        let id = made(Some(node));
        assert!(secret().secret_mark().is_on(&id));
        assert!(!other.secret_mark().is_on(&id));
        assert!(secret().connection_id_is_for(&id, node));
        assert!(!secret().connection_id_is_for(&id, NodeId::from_bytes([2; 32])));
        assert!(!other.connection_id_is_for(&id, node));
        assert_ne!(id, made(Some(node)));

        let for_anyone = made(None);
        assert!(secret().secret_mark().is_on(&for_anyone));
        assert!(!secret().connection_id_is_for(&for_anyone, node));
    }

    // spec: MCON#stealth-secrets
    #[test]
    fn a_secret_stays_out_of_debug_output() {
        assert_eq!(format!("{:?}", secret()), "StealthSecret(..)");
    }
}
