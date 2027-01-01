//! How two nodes find out which statements only one of them holds.

use std::collections::{BTreeSet, HashSet};

use aws_lc_rs::digest::{SHA256, digest};

use crate::{
    book::Set,
    cbor,
    fields::Fields,
    id::{NodeId, StatementId},
};

const BUCKETS: usize = 256;
const HASH: usize = 16;

/// What a node asks the other end for.
// spec: MWIR#held-statements
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asks {
    /// Its own admissions alone.
    Admissions = 0,
    Main = 1,
    Both = 2,
}

impl Asks {
    const ALL: [Self; 3] = [Self::Admissions, Self::Main, Self::Both];
}

/// The hashes of a set of statements, one for each bucket.
type Hashes = Vec<[u8; HASH]>;

/// Some of the buckets of each set.
pub(crate) type Buckets = [BTreeSet<u8>; 2];

/// The statements of each set, as the other end names them.
pub(crate) type Named = [HashSet<[u8; HASH]>; 2];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) asks: Asks,
    /// Nothing where it gives none.
    pub(crate) hashes: [Option<Hashes>; 2],
}

/// The statements a node held at one moment, to compare with those of another.
pub(crate) struct Holdings([Vec<StatementId>; 2]);

fn bucket(id: &StatementId) -> u8 {
    id.as_bytes()[0]
}

impl Holdings {
    pub(crate) fn new(held: impl Iterator<Item = (Set, StatementId)>) -> Self {
        let mut sets = [Vec::new(), Vec::new()];
        for (set, id) in held {
            sets[set as usize].push(id);
        }
        for set in &mut sets {
            set.sort();
        }
        Self(sets)
    }

    // spec: MWIR#held-statements
    fn hashes(&self, set: usize) -> Hashes {
        let mut rest = &self.0[set][..];
        (0..BUCKETS)
            .map(|number| {
                let (within, after) =
                    rest.split_at(rest.partition_point(|id| usize::from(bucket(id)) <= number));
                rest = after;
                let joined: Vec<_> = within.iter().flat_map(|id| *id.as_bytes()).collect();
                let hash = digest(&SHA256, &joined);
                *hash.as_ref().first_chunk().expect("longer than its start")
            })
            .collect()
    }

    pub(crate) fn summary(&self, asks: Asks) -> Summary {
        Summary {
            asks,
            hashes: [
                (asks != Asks::Admissions).then(|| self.hashes(0)),
                (asks == Asks::Both).then(|| self.hashes(1)),
            ],
        }
    }

    /// The buckets in which these differ from what the other end holds.
    // spec: MWIR#held-statements
    pub(crate) fn differing(&self, own: Asks, theirs: &Summary) -> Buckets {
        let differing = |set: usize| {
            let theirs = theirs.hashes[set].as_deref().unwrap_or_default();
            self.hashes(set)
                .iter()
                .enumerate()
                .filter(|(number, hash)| theirs.get(*number) != Some(hash))
                .map(|(number, _)| number as u8)
                .collect()
        };
        let both = own == Asks::Both && theirs.asks == Asks::Both;
        [
            differing(0),
            if both { differing(1) } else { BTreeSet::new() },
        ]
    }

    // spec: MWIR#held-statements
    pub(crate) fn encode_within(&self, listed: &Buckets) -> Vec<u8> {
        let names = |set: usize| -> Vec<u8> {
            self.0[set]
                .iter()
                .filter(|id| listed[set].contains(&bucket(id)))
                .flat_map(StatementId::prefix)
                .collect()
        };
        encode_pair(&names(0), &names(1))
    }
}

/// Whether a statement is among those to send first.
// spec: MWIR#what-is-sent
pub(crate) fn is_lacking(set: Set, id: StatementId, listed: &Buckets, named: &Named) -> bool {
    let set = set as usize;
    listed[set].contains(&bucket(&id)) && !named[set].contains(&id.prefix())
}

impl Summary {
    /// What to take one that can't be read as.
    // spec: MWIR#what-is-sent
    pub(crate) const UNREADABLE: Self = Self {
        asks: Asks::Both,
        hashes: [None, None],
    };

    pub(crate) fn encode(&self) -> Vec<u8> {
        let given = self.hashes.iter().flatten().count() as u64;
        cbor::encode(|out| {
            out.map(1 + given)?
                .i64(summary::ASKS)?
                .u64(self.asks as u64)?;
            for (key, hashes) in summary::HASHES.into_iter().zip(&self.hashes) {
                if let Some(hashes) = hashes {
                    out.i64(key)?.bytes(&hashes.concat())?;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn decode(encoded: &[u8]) -> Self {
        read_summary(encoded).unwrap_or(Self::UNREADABLE)
    }
}

mod summary {
    pub(super) const ASKS: i64 = 1;
    /// Of the main set, and then of the member set.
    pub(super) const HASHES: [i64; 2] = [2, 3];
}

// spec: MWIR#what-is-sent
fn read_summary(encoded: &[u8]) -> Option<Summary> {
    let fields = Fields::unlimited(encoded).ok()?;
    let hashes = summary::HASHES.map(|key| {
        let (hashes, over) = fields.bytes(key).ok()?.as_chunks();
        (over.is_empty() && hashes.len() == BUCKETS).then(|| hashes.to_vec())
    });
    let number = fields.unsigned(summary::ASKS).ok()?;
    let asks = match Asks::ALL.into_iter().find(|asks| *asks as u64 == number) {
        Some(asks) => asks,
        // One that asks for something not known here shows by what it gives
        // which of the sets it keeps.
        None => match &hashes {
            [Some(_), Some(_)] => Asks::Both,
            [Some(_), None] => Asks::Main,
            [None, _] => return None,
        },
    };
    Some(match (asks, hashes) {
        (Asks::Admissions, _) => Summary {
            asks,
            hashes: [None, None],
        },
        (Asks::Main, [Some(main), _]) => Summary {
            asks,
            hashes: [Some(main), None],
        },
        (Asks::Both, hashes @ [Some(_), Some(_)]) => Summary { asks, hashes },
        (Asks::Main | Asks::Both, _) => return None,
    })
}

fn encode_pair(main: &[u8], member: &[u8]) -> Vec<u8> {
    cbor::encode(|out| out.array(2)?.bytes(main)?.bytes(member).map(drop))
}

// spec: MWIR#held-statements
fn decode_pair(encoded: &[u8]) -> Option<[&[u8]; 2]> {
    let (mut decoder, 2..) = cbor::array(encoded)? else {
        return None;
    };
    Some([decoder.bytes().ok()?, decoder.bytes().ok()?])
}

pub(crate) fn encode_buckets(listed: &Buckets) -> Vec<u8> {
    let [main, member] = listed
        .each_ref()
        .map(|set| set.iter().copied().collect::<Vec<_>>());
    encode_pair(&main, &member)
}

/// Every bucket where the list can't be read.
// spec: MWIR#what-is-sent
pub(crate) fn decode_buckets(encoded: Option<&[u8]>) -> Buckets {
    let every = || -> BTreeSet<u8> { (0..=u8::MAX).collect() };
    encoded.and_then(decode_pair).map_or_else(
        || [every(), every()],
        |sets| sets.map(|set| set.iter().copied().collect()),
    )
}

/// Nothing where the names can't be read.
// spec: MWIR#what-is-sent
pub(crate) fn decode_named(encoded: Option<&[u8]>) -> Named {
    let sets = encoded.and_then(decode_pair).map(|sets| {
        sets.map(|set| {
            let (names, over) = set.as_chunks();
            over.is_empty().then(|| names.iter().copied().collect())
        })
    });
    match sets {
        Some([Some(main), Some(member)]) => [main, member],
        _ => Named::default(),
    }
}

/// The two ends that a connection's sets are told apart by.
pub(crate) type Ends = [NodeId; 2];

#[cfg(test)]
mod tests {
    use super::*;

    fn id(first: u8, second: u8) -> StatementId {
        let mut bytes = [0; 32];
        bytes[..2].copy_from_slice(&[first, second]);
        StatementId::from_bytes(bytes)
    }

    fn holding(main: &[StatementId], member: &[StatementId]) -> Holdings {
        let main = main.iter().map(|id| (Set::Main, *id));
        let member = member.iter().map(|id| (Set::Member, *id));
        Holdings::new(main.chain(member))
    }

    // spec: MWIR#held-statements
    #[test]
    fn a_bucket_is_hashed_from_the_ids_in_it_in_order() {
        let summary = holding(&[id(7, 2), id(255, 0), id(7, 1)], &[]).summary(Asks::Both);
        let main = summary.hashes[0].as_ref().unwrap();
        let hash = |bytes: &[u8]| digest(&SHA256, bytes).as_ref()[..HASH].to_vec();
        assert_eq!(main.len(), 256);
        assert_eq!(main[0][..], hash(b""));
        assert_eq!(
            main[7][..],
            hash(&[*id(7, 1).as_bytes(), *id(7, 2).as_bytes()].concat())
        );
        assert_eq!(main[255][..], hash(id(255, 0).as_bytes()));
        assert_eq!(summary.hashes[1].as_ref().unwrap()[7][..], hash(b""));
    }

    // spec: MWIR#held-statements
    #[test]
    fn a_summary_gives_only_the_hashes_of_what_is_asked_for() {
        let held = holding(&[id(1, 1)], &[id(2, 2)]);
        for (asks, number, given) in [
            (Asks::Admissions, 0, [false, false]),
            (Asks::Main, 1, [true, false]),
            (Asks::Both, 2, [true, true]),
        ] {
            let summary = held.summary(asks);
            let fields = 0xa1 + given.iter().filter(|given| **given).count() as u8;
            assert_eq!(summary.encode()[..3], [fields, 1, number]);
            assert_eq!(summary.hashes.each_ref().map(Option::is_some), given);
            assert_eq!(Summary::decode(&summary.encode()), summary);
        }
        assert_eq!(held.summary(Asks::Admissions).encode(), [0xa1, 1, 0]);
        assert_eq!(held.summary(Asks::Both).encode().len(), 8_203);
    }

    // spec: MWIR#what-is-sent
    #[test]
    fn what_is_asked_for_shows_by_the_hashes_where_it_is_not_known() {
        let held = holding(&[id(1, 1)], &[id(2, 2)]);
        let asking = |asks, number: u8| {
            let mut written = held.summary(asks).encode();
            written[2] = number;
            Summary::decode(&written)
        };
        assert_eq!(asking(Asks::Both, 9), held.summary(Asks::Both));
        assert_eq!(asking(Asks::Main, 9), held.summary(Asks::Main));
        assert_eq!(asking(Asks::Admissions, 9), Summary::UNREADABLE);
        // It asks for the main set alone, whatever else it gives.
        assert_eq!(asking(Asks::Both, 1), held.summary(Asks::Main));

        let mut more = held.summary(Asks::Both).encode();
        more[0] += 1;
        let known = [&more[..], &[0x18, 99, 0xf5]].concat();
        assert_eq!(Summary::decode(&known), held.summary(Asks::Both));
        let limited = [&more[..], &[0x20, 0xf5]].concat();
        assert_eq!(Summary::decode(&limited), Summary::UNREADABLE);
    }

    // spec: MWIR#held-statements
    #[test]
    fn only_what_differs_is_listed() {
        let ours = holding(&[id(1, 1), id(2, 1)], &[id(9, 1)]);
        let theirs = holding(&[id(1, 1), id(2, 2), id(3, 1)], &[id(8, 1)]);
        let listed = ours.differing(Asks::Both, &theirs.summary(Asks::Both));
        assert_eq!(listed, [BTreeSet::from([2, 3]), BTreeSet::from([8, 9])]);
        let named = decode_named(Some(&theirs.encode_within(&listed)));
        assert!(is_lacking(Set::Main, id(2, 1), &listed, &named));
        assert!(!is_lacking(Set::Main, id(1, 1), &listed, &named));
        assert!(!is_lacking(Set::Main, id(3, 1), &listed, &named));
        assert!(is_lacking(Set::Member, id(9, 1), &listed, &named));

        for (own, asked) in [(Asks::Main, Asks::Both), (Asks::Both, Asks::Main)] {
            let listed = ours.differing(own, &theirs.summary(asked));
            assert_eq!(listed, [BTreeSet::from([2, 3]), BTreeSet::new()]);
        }
        let same = ours.differing(Asks::Both, &ours.summary(Asks::Both));
        assert_eq!(same, Buckets::default());
    }

    // spec: MWIR#what-is-sent
    #[test]
    fn what_cannot_be_read_has_everything_sent() {
        for unreadable in [
            &[][..],
            &[0x80],
            &[0xa0],
            &[0xa1, 1, 3],
            &[0xa2, 1, 1, 2, 0x40],
            &[0xa1, 1, 2],
            &[0xa1, 1, 0x18, 0],
        ] {
            assert_eq!(Summary::decode(unreadable), Summary::UNREADABLE);
        }
        let ours = holding(&[id(1, 1)], &[]);
        let listed = ours.differing(Asks::Both, &Summary::UNREADABLE);
        assert_eq!(listed.each_ref().map(BTreeSet::len), [256, 256]);

        for unreadable in [None, Some(&[0x81, 0x40][..]), Some(&[0x82, 0, 0x40])] {
            let listed = decode_buckets(unreadable);
            assert_eq!(listed.each_ref().map(BTreeSet::len), [256, 256]);
            assert_eq!(decode_named(unreadable), Named::default());
        }
        assert_eq!(decode_named(Some(&[0x82, 0x41, 1, 0x40])), Named::default());
        let some = [BTreeSet::from([1, 200]), BTreeSet::from([3])];
        assert_eq!(decode_buckets(Some(&encode_buckets(&some))), some);
        // Items yet to be thought of.
        let longer = [&[0x83][..], &encode_buckets(&some)[1..], &[0xf6]].concat();
        assert_eq!(decode_buckets(Some(&longer)), some);
        let name = [&[0x83, 0x50][..], &[7; HASH], &[0x40, 0xf6]].concat();
        assert_eq!(decode_named(Some(&name))[0], HashSet::from([[7; HASH]]));
    }
}
