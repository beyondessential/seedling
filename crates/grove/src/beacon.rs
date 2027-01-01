//! The datagrams by which nodes of one mesh find each other on a local network.

use std::ops::RangeInclusive;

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
    /// How long one made by this version is.
    pub(crate) const LEN: usize = 1 + NONCE_LEN + CONTENTS_LEN + TAG_LEN;
    /// How long any is, whatever a later version adds to it.
    // spec: MWIR#beacon-answers
    pub(crate) const LENGTHS: RangeInclusive<usize> = Self::LEN..=1200;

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
    pub(crate) fn open(secret: &StealthSecret, datagram: &[u8]) -> Option<Self> {
        if !Self::LENGTHS.contains(&datagram.len()) {
            return None;
        }
        let mut datagram = datagram.to_vec();
        let (first_byte, rest) = datagram.split_at_mut(1);
        if first_byte[0] & QUIC_BIT != 0 {
            return None;
        }
        let (nonce, sealed) = rest.split_at_mut(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let contents = key(secret)
            .open_in_place(nonce, Aad::from(&*first_byte), sealed)
            .ok()?;
        let (kind, rest) = contents.split_first()?;
        let value = *rest.first_chunk()?;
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
pub(crate) mod testing {
    use super::*;

    /// Seals contents of any length, as a later version may.
    pub(crate) fn sealed(secret: &StealthSecret, contents: &[u8]) -> Vec<u8> {
        let (first, nonce) = ([0xa5], [9; NONCE_LEN]);
        let mut sealed = contents.to_vec();
        key(secret)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&first),
                &mut sealed,
            )
            .unwrap();
        [&first[..], &nonce, &sealed].concat()
    }

    /// A beacon with this many bytes more than this version gives one.
    pub(crate) fn longer(secret: &StealthSecret, more: usize) -> Vec<u8> {
        let contents = [&[kind::CALL][..], &[7; VALUE_LEN], &vec![3; more]].concat();
        sealed(secret, &contents)
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::*, *};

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

    // spec: MWIR#beacon-answers
    #[test]
    fn a_longer_beacon_is_read_up_to_what_is_known() {
        let value = [7; VALUE_LEN];
        for more in [0, 1, 500, 1200 - Beacon::LEN] {
            let opened = Beacon::open(&secret(), &longer(&secret(), more));
            assert_eq!(opened, Some(Beacon::Call(value)), "{more} more");
        }
        let too_long = longer(&secret(), 1201 - Beacon::LEN);
        assert_eq!(Beacon::open(&secret(), &too_long), None);
        let too_short = [&[kind::CALL][..], &value[1..]].concat();
        assert_eq!(
            Beacon::open(&secret(), &sealed(&secret(), &too_short)),
            None
        );
        let unknown = [&[3][..], &value].concat();
        assert_eq!(Beacon::open(&secret(), &sealed(&secret(), &unknown)), None);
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
