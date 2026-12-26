//! The datagrams by which nodes of one mesh find each other on a local network.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use rand::Rng;

use crate::secret::StealthSecret;

/// The bit of a datagram's first byte that every QUIC packet here has set.
// spec: MWIR#beacon-datagrams
pub(crate) const QUIC_BIT: u8 = 0x40;

const VALUE_LEN: usize = 16;
const CONTENTS_LEN: usize = 1 + VALUE_LEN;
const TAG_LEN: usize = 16;

/// What an answer repeats of the beacon it answers.
pub(crate) type Value = [u8; VALUE_LEN];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Beacon {
    Call(Value),
    Answer(Value),
}

// spec: MWIR#beacon-datagrams
mod kind {
    pub(super) const CALL: u8 = 1;
    pub(super) const ANSWER: u8 = 2;
}

impl Beacon {
    pub(crate) const LEN: usize = 1 + NONCE_LEN + CONTENTS_LEN + TAG_LEN;

    /// A beacon like no other.
    pub(crate) fn call() -> (Self, Value) {
        let mut value = [0; VALUE_LEN];
        rand::rng().fill_bytes(&mut value);
        (Self::Call(value), value)
    }

    pub(crate) fn seal(self, secret: &StealthSecret) -> [u8; Self::LEN] {
        let mut drawn = [0; 1 + NONCE_LEN];
        rand::rng().fill_bytes(&mut drawn);
        let [first, nonce @ ..] = drawn;
        self.seal_with(secret, first, nonce)
    }

    // spec: MWIR#beacon-datagrams
    fn seal_with(
        self,
        secret: &StealthSecret,
        first: u8,
        nonce: [u8; NONCE_LEN],
    ) -> [u8; Self::LEN] {
        let (kind, value) = match self {
            Self::Call(value) => (kind::CALL, value),
            Self::Answer(value) => (kind::ANSWER, value),
        };
        let mut datagram = [0; Self::LEN];
        let (first_byte, rest) = datagram.split_at_mut(1);
        let (nonce_bytes, sealed) = rest.split_at_mut(NONCE_LEN);
        let (contents, tag) = sealed.split_at_mut(CONTENTS_LEN);
        first_byte[0] = first & !QUIC_BIT;
        nonce_bytes.copy_from_slice(&nonce);
        contents[0] = kind;
        contents[1..].copy_from_slice(&value);
        let made = key(secret)
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&*first_byte),
                contents,
            )
            .expect("no longer than AES-GCM can seal");
        tag.copy_from_slice(made.as_ref());
        datagram
    }

    /// Read a datagram, which gives nothing where it isn't one under `secret`.
    // spec: MWIR#beacon-answers
    pub(crate) fn open(secret: &StealthSecret, datagram: &[u8; Self::LEN]) -> Option<Self> {
        let mut datagram = *datagram;
        let (first_byte, rest) = datagram.split_at_mut(1);
        if first_byte[0] & QUIC_BIT != 0 {
            return None;
        }
        let (nonce, sealed) = rest.split_at_mut(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let contents = key(secret)
            .open_in_place(nonce, Aad::from(&*first_byte), sealed)
            .ok()?;
        let (kind, value) = contents.split_first()?;
        let value = (*value).try_into().ok()?;
        match *kind {
            kind::CALL => Some(Self::Call(value)),
            kind::ANSWER => Some(Self::Answer(value)),
            _ => None,
        }
    }
}

fn key(secret: &StealthSecret) -> LessSafeKey {
    let key = UnboundKey::new(&AES_256_GCM, &secret.beacon_key());
    LessSafeKey::new(key.expect("32 bytes, as AES-256 takes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> StealthSecret {
        StealthSecret::from_bytes(std::array::from_fn(|i| i as u8))
    }

    // The expected bytes come from Python's `cryptography`.
    // spec: MWIR#beacon-datagrams
    #[test]
    fn a_beacon_matches_that_of_another_implementation() {
        let value = std::array::from_fn(|i| 0x80 + i as u8);
        let nonce = std::array::from_fn(|i| 0x10 + i as u8);
        let sealed = Beacon::Call(value).seal_with(&secret(), 0xe5, nonce);
        assert_eq!(sealed.len(), 46);
        assert_eq!(
            hex::encode(sealed),
            "a5101112131415161718191a1b6d3ec3fbef44b1111f95fee96ce3056576a39b5eb68f3a5476f5726b2ba3dd16d8"
        );
        assert_eq!(Beacon::open(&secret(), &sealed), Some(Beacon::Call(value)));
    }

    // spec: MWIR#beacon-datagrams
    // spec: MWIR#beacon-answers
    #[test]
    fn a_beacon_is_read_only_whole_and_under_its_own_secret() {
        let (call, value) = Beacon::call();
        for _ in 0..100 {
            let sealed = call.seal(&secret());
            assert_eq!(sealed[0] & QUIC_BIT, 0);
            assert_eq!(Beacon::open(&secret(), &sealed), Some(call));
        }
        let sealed = Beacon::Answer(value).seal(&secret());
        assert_eq!(
            Beacon::open(&secret(), &sealed),
            Some(Beacon::Answer(value))
        );
        assert_eq!(Beacon::open(&StealthSecret::generate(), &sealed), None);
        for at in 0..sealed.len() {
            let mut altered = sealed;
            altered[at] ^= 1;
            assert_eq!(Beacon::open(&secret(), &altered), None, "byte {at}");
        }
    }
}
