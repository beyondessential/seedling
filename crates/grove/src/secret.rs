//! Stealth secrets, and what is derived from them.

use std::fmt;

use aws_lc_rs::hkdf;
use noq::ConnectionId;
use rand::Rng;
use zeroize::ZeroizeOnDrop;

use crate::id::NodeId;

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

    /// A connection ID that tells `node`, and nobody without the secret, that
    /// the connection is for it.
    // spec: MWIR#first-packets
    pub(crate) fn connection_id_for(&self, node: NodeId) -> ConnectionId {
        let mut id = [0; 20];
        let (random, tag) = id.split_at_mut(8);
        rand::rng().fill_bytes(random);
        tag.copy_from_slice(&self.node_tag(node, random));
        ConnectionId::new(&id)
    }

    /// Whether `id` was made by [`Self::connection_id_for`] for `node`.
    pub(crate) fn connection_id_is_for(&self, id: &[u8], node: NodeId) -> bool {
        id.len() == 20 && self.node_tag(node, &id[..8]) == id[8..]
    }

    // spec: MWIR#keys-derived-from-a-stealth-secret
    fn node_tag(&self, node: NodeId, random: &[u8]) -> [u8; 12] {
        self.derive(&[b"grove node", node.as_bytes(), random])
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
    // and the secret ID from `openssl kdf` as well.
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
        assert_eq!(
            hex(&secret().node_tag(node, &random)),
            "f891a7708ee06933e0eecd8d"
        );
    }

    // spec: MWIR#first-packets
    #[test]
    fn a_connection_id_is_for_one_node_under_one_secret() {
        let node = NodeId::from_bytes([1; 32]);
        let id = secret().connection_id_for(node);
        assert_eq!(id.len(), 20);
        assert!(secret().connection_id_is_for(&id, node));
        assert!(!secret().connection_id_is_for(&id, NodeId::from_bytes([2; 32])));
        assert!(!StealthSecret::generate().connection_id_is_for(&id, node));
        assert!(!secret().connection_id_is_for(&id[..19], node));
        assert_ne!(id, secret().connection_id_for(node));
    }

    // spec: MCON#stealth-secrets
    #[test]
    fn a_secret_stays_out_of_debug_output() {
        assert_eq!(format!("{:?}", secret()), "StealthSecret(..)");
    }
}
