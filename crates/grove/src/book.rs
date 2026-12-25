//! What a node knows, kept in step with the state it has saved.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use rand::RngExt;
use snafu::{OptionExt, Snafu};

use crate::{
    id::NodeId,
    secret::{SecretId, StealthSecret},
    state::{Change, SavedSecret, State, StateError},
    statement::{AnnouncementNumber, Content, LatestSecret, Signed},
};

/// Which connection something came by.
pub(crate) type ConnectionNumber = usize;

/// How many statements of a stealth secret that a node cannot act on it keeps
/// to pass on.
// spec: MWIR#stealth-secret-statements
const MAX_LIMITED_SECRETS: usize = 16;

#[derive(Debug, Snafu)]
pub enum BookError {
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("a counter has reached the highest number there is"))]
    CounterSpent,
}

/// A statement to pass on, with when it was first held here.
#[derive(Clone, Debug)]
struct Passing {
    signed: Signed,
    revision: u64,
    from: Option<ConnectionNumber>,
}

#[derive(Clone, Debug)]
pub(crate) struct HeldSecret {
    pub(crate) number: u64,
    pub(crate) secret: StealthSecret,
    passing: Option<Passing>,
}

impl HeldSecret {
    pub(crate) fn latest(&self) -> LatestSecret {
        LatestSecret {
            number: self.number,
            id: self.secret.id(),
        }
    }
}

#[derive(Clone, Debug)]
struct HeldAnnouncements {
    newest: Passing,
    /// The newest that can be acted on, where the newest is limited in a way
    /// not known here.
    understood: Option<Passing>,
}

pub(crate) struct Book {
    state: Arc<dyn State>,
    counters: BTreeMap<NodeId, u64>,
    seen: BTreeMap<NodeId, Signed>,
    /// The current secret first, and then the former ones from the latest.
    secrets: Vec<HeldSecret>,
    retired: BTreeSet<SecretId>,
    limited_secrets: Vec<Passing>,
    announcements: BTreeMap<NodeId, HeldAnnouncements>,
    revision: u64,
}

fn announcement_number(signed: &Signed) -> Option<AnnouncementNumber> {
    match signed.statement.unlimited() {
        Content::Announcement(said) => Some(said.number),
        _ => None,
    }
}

fn counter(signed: &Signed) -> Option<u64> {
    match signed.statement.unlimited() {
        Content::MeshKey(said) => Some(said.counter),
        _ => None,
    }
}

impl Book {
    pub(crate) fn open(state: Arc<dyn State>) -> Result<Self, StateError> {
        let saved = state.load()?;
        let read = |bytes: &[u8]| Signed::decode(bytes).map_err(StateError::load);
        let passing = |signed| Passing {
            signed,
            revision: 1,
            from: None,
        };

        let mut seen = BTreeMap::new();
        for (peer, bytes) in &saved.seen {
            let signed = read(bytes)?;
            if counter(&signed).is_none() {
                return Err(StateError::load("not a mesh key statement"));
            }
            seen.insert(*peer, signed);
        }

        let mut secrets = Vec::new();
        for held in saved.secrets {
            secrets.push(HeldSecret {
                number: held.number,
                secret: held.secret,
                passing: held.signed.as_deref().map(read).transpose()?.map(passing),
            });
        }

        let mut limited_secrets = Vec::new();
        for bytes in &saved.limited_secrets {
            limited_secrets.push(passing(read(bytes)?));
        }

        let mut announcements = BTreeMap::new();
        for (node, kept) in &saved.announcements {
            let mut kept = kept
                .iter()
                .map(|bytes| {
                    let signed = read(bytes)?;
                    let number = announcement_number(&signed)
                        .ok_or_else(|| StateError::load("not an announcement"))?;
                    Ok((number, passing(signed)))
                })
                .collect::<Result<Vec<_>, StateError>>()?;
            kept.sort_by_key(|(number, _)| *number);
            let mut held = None;
            for (_, passing) in kept {
                held = Some(HeldAnnouncements::after(held, passing));
            }
            if let Some(held) = held {
                announcements.insert(*node, held);
            }
        }

        let mut book = Self {
            state,
            counters: saved.counters,
            seen,
            secrets,
            retired: saved.retired,
            limited_secrets,
            announcements,
            revision: 1,
        };
        book.sort_secrets();
        Ok(book)
    }

    /// Goes up with each change to what is passed on to other nodes.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    // spec: MCON#rotation
    fn sort_secrets(&mut self) {
        self.secrets
            .sort_by_cached_key(|held| (Reverse(held.number), held.secret.clone()));
    }

    /// Raise the counter of one of this node's identities, past `overtaken_by`
    /// where a peer has shown it a higher one.
    // spec: MWIR#mesh-key-statements
    // spec: MIDN#counters
    pub(crate) fn raise_counter(
        &mut self,
        identity: NodeId,
        overtaken_by: Option<u64>,
    ) -> Result<u64, BookError> {
        const LEAP: u64 = 1 << 32;

        let held = self.counter(identity);
        let step = rand::rng().random_range(1..=65_536u64);
        let counter = match overtaken_by {
            Some(higher) => held.max(higher).checked_add(LEAP + step),
            None => held.checked_add(step),
        }
        .context(CounterSpentSnafu)?;
        self.state.save(&Change::Counter { identity, counter })?;
        self.counters.insert(identity, counter);
        Ok(counter)
    }

    pub(crate) fn counter(&self, identity: NodeId) -> u64 {
        self.counters.get(&identity).copied().unwrap_or(0)
    }

    /// The statement with the highest counter seen from a peer.
    pub(crate) fn highest_seen(&self, peer: NodeId) -> Option<(u64, &Signed)> {
        let signed = self.seen.get(&peer)?;
        Some((counter(signed)?, signed))
    }

    // spec: MIDN#counters
    pub(crate) fn note_seen(&mut self, signed: Signed) -> Result<(), StateError> {
        let peer = signed.statement.signer();
        self.state.save(&Change::Seen {
            peer,
            signed: signed.encode(),
        })?;
        self.seen.insert(peer, signed);
        Ok(())
    }

    pub(crate) fn current_secret(&self) -> Option<&HeldSecret> {
        self.secrets.first()
    }

    /// The current secret and then each former one that is still accepted.
    pub(crate) fn secrets(&self) -> &[HeldSecret] {
        &self.secrets
    }

    /// Hold a stealth secret, and say whether that changed anything.
    pub(crate) fn hold_secret(
        &mut self,
        number: u64,
        secret: StealthSecret,
        signed: Option<Signed>,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        let id = secret.id();
        if self.retired.contains(&id) {
            return Ok(false);
        }
        let held = self.secrets.iter().position(|held| held.secret == secret);
        if held.is_some_and(|held| signed.is_none() || self.secrets[held].passing.is_some()) {
            return Ok(false);
        }

        self.state.save(&Change::Secret(SavedSecret {
            number,
            secret: secret.clone(),
            signed: signed.as_ref().map(Signed::encode),
        }))?;
        self.revision += 1;
        if let Some(held) = held {
            self.secrets.remove(held);
        }
        self.secrets.push(HeldSecret {
            number,
            secret,
            passing: signed.map(|signed| Passing {
                signed,
                revision: self.revision,
                from,
            }),
        });
        self.sort_secrets();
        Ok(true)
    }

    /// Keep a secret's statement only to pass it on.
    // spec: MWIR#unknown-fields
    pub(crate) fn hold_limited_secret(
        &mut self,
        signed: Signed,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        if self
            .limited_secrets
            .iter()
            .any(|held| held.signed == signed)
        {
            return Ok(false);
        }
        // spec: MWIR#stealth-secret-statements
        let kept: Vec<_> = self
            .limited_secrets
            .iter()
            .map(|held| &held.signed)
            .chain([&signed])
            .collect();
        let over = kept.len().saturating_sub(MAX_LIMITED_SECRETS);
        let encoded = kept[over..].iter().map(|held| held.encode()).collect();
        self.state.save(&Change::LimitedSecrets(encoded))?;
        self.revision += 1;
        self.limited_secrets.drain(..over);
        self.limited_secrets.push(Passing {
            signed,
            revision: self.revision,
            from,
        });
        Ok(true)
    }

    /// Stop accepting a former secret. The current one is never retired.
    // spec: MCON#rotation
    pub(crate) fn retire(&mut self, id: SecretId) -> Result<bool, StateError> {
        let former = self.secrets.iter().skip(1);
        if !former.map(|held| held.secret.id()).any(|held| held == id) {
            return Ok(false);
        }
        self.state.save(&Change::Retired(id))?;
        self.revision += 1;
        self.secrets.retain(|held| held.secret.id() != id);
        self.retired.insert(id);
        Ok(true)
    }

    pub(crate) fn retired(&self) -> &BTreeSet<SecretId> {
        &self.retired
    }

    /// The former secrets that every one of `nodes` is known to hold a later
    /// one than.
    // spec: MCON#rotation
    pub(crate) fn outdated(&self, nodes: &[NodeId]) -> Vec<SecretId> {
        self.secrets
            .iter()
            .skip(1)
            .filter(|former| {
                nodes.iter().all(|node| {
                    self.announcement(*node)
                        .is_some_and(|said| self.is_later(said, former))
                })
            })
            .map(|former| former.secret.id())
            .collect()
    }

    fn is_later(&self, said: LatestSecret, former: &HeldSecret) -> bool {
        if said.number != former.number {
            return said.number > former.number;
        }
        // A secret not held here has no order to work out, so the node isn't
        // known to hold a later one.
        self.secrets
            .iter()
            .any(|held| held.secret.id() == said.id && held.secret < former.secret)
    }

    /// Whether a node is known to hold the current secret.
    pub(crate) fn is_up_to_date(&self, node: NodeId) -> bool {
        let current = self.current_secret().map(HeldSecret::latest);
        current.is_some() && self.announcement(node) == current
    }

    fn announcement(&self, node: NodeId) -> Option<LatestSecret> {
        match self.announced(node)?.statement.understood()? {
            Content::Announcement(said) => Some(said.latest_secret),
            _ => None,
        }
    }

    /// The newest announcement by a node that can be acted on.
    pub(crate) fn announced(&self, node: NodeId) -> Option<&Signed> {
        let held = self.announcements.get(&node)?;
        let signed = &held.understood.as_ref().unwrap_or(&held.newest).signed;
        signed.statement.understood().is_some().then_some(signed)
    }

    /// Hold an announcement in place of any earlier one by its signer, and say
    /// whether that changed anything.
    // spec: MCON#finding-peers
    pub(crate) fn hold_announcement(
        &mut self,
        signed: Signed,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        let node = signed.statement.signer();
        let held = self.announcements.get(&node);
        if held.is_some_and(|held| {
            announcement_number(&signed) <= announcement_number(&held.newest.signed)
        }) {
            return Ok(false);
        }
        let revision = self.revision + 1;
        let held = HeldAnnouncements::after(
            held.cloned(),
            Passing {
                signed,
                revision,
                from,
            },
        );
        self.state.save(&Change::Announcements {
            node,
            signed: held
                .understood
                .iter()
                .chain([&held.newest])
                .map(|passing| passing.signed.encode())
                .collect(),
        })?;
        self.revision = revision;
        self.announcements.insert(node, held);
        Ok(true)
    }

    /// Every statement first held after `revision`, apart from those that came
    /// by the connection `to`. Secrets are first.
    pub(crate) fn passing_since(&self, revision: u64, to: ConnectionNumber) -> Vec<Signed> {
        self.secrets
            .iter()
            .filter_map(|held| held.passing.as_ref())
            .chain(&self.limited_secrets)
            .chain(self.announcements.values().map(|held| &held.newest))
            .filter(|passing| passing.revision > revision && passing.from != Some(to))
            .map(|passing| passing.signed.clone())
            .collect()
    }
}

impl HeldAnnouncements {
    // spec: MWIR#unknown-fields
    fn after(held: Option<Self>, newest: Passing) -> Self {
        let understood = match newest.signed.statement.understood() {
            Some(_) => None,
            None => held.and_then(|held| {
                held.understood.or_else(|| {
                    held.newest
                        .signed
                        .statement
                        .understood()
                        .is_some()
                        .then_some(held.newest)
                })
            }),
        };
        Self { newest, understood }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cbor,
        id::MeshId,
        key::IdentityKey,
        state::{MemoryState, Saved},
        statement::{Announcement, SecretStatement, Statement, sign_body},
    };

    const MESH: MeshId = MeshId::from_bytes([5; 16]);

    fn identity(byte: u8) -> IdentityKey {
        IdentityKey::from_seed(&[byte; 32])
    }

    fn secret(byte: u8) -> StealthSecret {
        StealthSecret::from_bytes([byte; 32])
    }

    fn signed(signer: &IdentityKey, content: Content) -> Signed {
        Signed {
            key: signer.public().clone(),
            statement: Statement::sign(signer, MESH, content),
        }
    }

    fn announcement(signer: &IdentityKey, sequence: u64, latest: LatestSecret) -> Signed {
        signed(
            signer,
            Content::Announcement(Announcement {
                number: AnnouncementNumber {
                    counter: 1,
                    sequence,
                },
                addresses: vec![],
                latest_secret: latest,
            }),
        )
    }

    fn limited_announcement(signer: &IdentityKey, sequence: u64) -> Signed {
        let body = cbor::encode(|out| {
            out.map(8)?;
            out.u8(1)?.u8(3)?;
            out.u8(2)?.bytes(MESH.as_bytes())?;
            out.u8(3)?.bytes(signer.node_id().as_bytes())?;
            out.u8(4)?.array(2)?.u8(1)?.u64(sequence)?;
            out.u8(5)?.array(0)?;
            out.u8(6)?.u8(0)?;
            out.u8(7)?.bytes(&[0; 16])?;
            out.i8(-1)?.bool(true)?;
            Ok(())
        });
        Signed {
            key: signer.public().clone(),
            statement: Statement::verify(&sign_body(signer, &body), signer.public()).unwrap(),
        }
    }

    fn limited_secret(signer: &IdentityKey, number: u64) -> Signed {
        let body = cbor::encode(|out| {
            out.map(6)?;
            out.u8(1)?.u8(2)?;
            out.u8(2)?.bytes(MESH.as_bytes())?;
            out.u8(3)?.bytes(signer.node_id().as_bytes())?;
            out.u8(4)?.u64(number)?;
            out.u8(5)?.bytes(secret(number as u8).as_bytes())?;
            out.i8(-1)?.bool(true)?;
            Ok(())
        });
        Signed {
            key: signer.public().clone(),
            statement: Statement::verify(&sign_body(signer, &body), signer.public()).unwrap(),
        }
    }

    fn book() -> (Arc<MemoryState>, Book) {
        let state = Arc::new(MemoryState::default());
        let book = Book::open(state.clone()).unwrap();
        (state, book)
    }

    fn numbers(book: &Book) -> Vec<(u64, u8)> {
        book.secrets()
            .iter()
            .map(|held| (held.number, held.secret.as_bytes()[0]))
            .collect()
    }

    // spec: MCON#rotation
    #[test]
    fn the_current_secret_has_the_highest_number_and_then_the_lowest_bytes() {
        let (_, mut book) = book();
        for (number, byte) in [(1, 7), (0, 1), (2, 9), (2, 3)] {
            assert!(book.hold_secret(number, secret(byte), None, None).unwrap());
        }
        assert_eq!(numbers(&book), [(2, 3), (2, 9), (1, 7), (0, 1)]);
        assert!(!book.hold_secret(0, secret(1), None, None).unwrap());
    }

    // spec: MCON#rotation
    #[test]
    fn a_retired_secret_does_not_come_back() {
        let (state, mut book) = book();
        book.hold_secret(0, secret(1), None, None).unwrap();
        book.hold_secret(1, secret(2), None, None).unwrap();
        assert!(!book.retire(secret(2).id()).unwrap(), "the current one");
        assert!(!book.retire(secret(3).id()).unwrap(), "one not held");
        assert!(book.retire(secret(1).id()).unwrap());
        assert!(!book.hold_secret(0, secret(1), None, None).unwrap());
        assert_eq!(numbers(&book), [(1, 2)]);

        let mut book = Book::open(state).unwrap();
        assert!(!book.hold_secret(0, secret(1), None, None).unwrap());
        assert_eq!(numbers(&book), [(1, 2)]);
    }

    // spec: MCON#rotation
    #[test]
    fn a_secret_is_outdated_once_every_node_has_a_later_one() {
        let (_, mut book) = book();
        let (one, two) = (identity(1), identity(2));
        let nodes = [one.node_id(), two.node_id()];
        for (number, byte) in [(0, 1), (1, 2), (1, 3)] {
            book.hold_secret(number, secret(byte), None, None).unwrap();
        }
        let latest = |number, byte| LatestSecret {
            number,
            id: secret(byte).id(),
        };
        assert_eq!(book.outdated(&nodes), []);

        let hold = |book: &mut Book, signed| book.hold_announcement(signed, None).unwrap();
        hold(&mut book, announcement(&one, 1, latest(1, 2)));
        assert_eq!(book.outdated(&nodes), [], "nothing is known of the other");
        assert!(book.is_up_to_date(one.node_id()));

        // Of the two numbered 1, the one this node holds is the former.
        hold(&mut book, announcement(&two, 1, latest(1, 3)));
        assert_eq!(book.outdated(&nodes), [secret(1).id()]);
        assert!(!book.is_up_to_date(two.node_id()));

        // One not held here can't be put in order.
        hold(&mut book, announcement(&two, 2, latest(1, 9)));
        assert_eq!(book.outdated(&nodes), [secret(1).id()]);

        hold(&mut book, announcement(&two, 3, latest(1, 2)));
        assert_eq!(book.outdated(&nodes), [secret(3).id(), secret(1).id()]);

        // A node ahead of this one holds a later secret than any here.
        hold(&mut book, announcement(&two, 4, latest(2, 8)));
        assert_eq!(book.outdated(&nodes), [secret(3).id(), secret(1).id()]);
    }

    // spec: MCON#finding-peers
    // spec: MWIR#announcements
    #[test]
    fn only_a_higher_announcement_replaces_one_held() {
        let (state, mut book) = book();
        let one = identity(1);
        let latest = |number| LatestSecret {
            number,
            id: secret(1).id(),
        };
        let second = announcement(&one, 2, latest(2));
        assert!(book.hold_announcement(second.clone(), None).unwrap());
        for signed in [second.clone(), announcement(&one, 1, latest(1))] {
            assert!(!book.hold_announcement(signed, None).unwrap());
        }
        assert_eq!(book.announced(one.node_id()), Some(&second));
        let book = Book::open(state).unwrap();
        assert_eq!(book.announced(one.node_id()), Some(&second));
    }

    // spec: MWIR#unknown-fields
    #[test]
    fn a_limited_announcement_is_passed_on_and_not_acted_on() {
        let (state, mut book) = book();
        let one = identity(1);
        let plain = announcement(
            &one,
            1,
            LatestSecret {
                number: 1,
                id: secret(1).id(),
            },
        );
        book.hold_announcement(plain.clone(), None).unwrap();
        for sequence in [2, 3] {
            let limited = limited_announcement(&one, sequence);
            assert!(book.hold_announcement(limited.clone(), None).unwrap());
            for book in [&book, &Book::open(state.clone()).unwrap()] {
                assert_eq!(book.passing_since(0, 0), std::slice::from_ref(&limited));
                assert_eq!(book.announced(one.node_id()), Some(&plain));
            }
        }
    }

    // spec: MWIR#mesh-key-statements
    #[test]
    fn a_counter_is_raised_at_random_and_leaps_when_overtaken() {
        let (state, mut book) = book();
        let own = identity(1).node_id();
        let mut last = 0;
        for _ in 0..100 {
            let counter = book.raise_counter(own, None).unwrap();
            assert!((last + 1..=last + 65_536).contains(&counter));
            last = counter;
        }
        assert_eq!(Book::open(state).unwrap().counter(own), last);

        let leapt = book.raise_counter(own, Some(1 << 40)).unwrap() - (1 << 40);
        assert!(((1 << 32) + 1..=(1 << 32) + 65_536).contains(&leapt));

        assert!(matches!(
            book.raise_counter(own, Some(u64::MAX)),
            Err(BookError::CounterSpent)
        ));
    }

    #[test]
    fn what_came_by_a_connection_is_not_sent_back_on_it() {
        let (_, mut book) = book();
        let one = identity(1);
        let content = Content::Secret(SecretStatement {
            number: 1,
            secret: secret(1),
        });
        book.hold_secret(1, secret(1), Some(signed(&one, content)), Some(7))
            .unwrap();
        assert_eq!(book.passing_since(0, 7), []);
        assert_eq!(book.passing_since(0, 8).len(), 1);
        assert_eq!(book.passing_since(book.revision(), 8), []);
    }

    #[test]
    fn state_that_cannot_be_read_is_an_error() {
        let node = identity(1).node_id();
        let mut unreadable = Saved::default();
        unreadable.announcements.insert(node, vec![vec![0]]);
        assert!(Book::open(Arc::new(MemoryState::new(unreadable))).is_err());
        let mut unreadable = Saved::default();
        unreadable.seen.insert(node, vec![]);
        assert!(Book::open(Arc::new(MemoryState::new(unreadable))).is_err());
    }

    /// Refuses to save anything.
    struct Full;

    impl State for Full {
        fn load(&self) -> Result<Saved, StateError> {
            Ok(Saved::default())
        }

        fn save(&self, _: &Change) -> Result<(), StateError> {
            Err(StateError::save("no space left"))
        }
    }

    #[test]
    fn a_change_that_cannot_be_saved_changes_nothing() {
        let mut book = Book::open(Arc::new(Full)).unwrap();
        let own = identity(1);
        assert!(book.raise_counter(own.node_id(), None).is_err());
        assert_eq!(book.counter(own.node_id()), 0);
        assert!(book.hold_secret(0, secret(1), None, None).is_err());
        assert!(book.secrets().is_empty());
        let latest = LatestSecret {
            number: 0,
            id: secret(1).id(),
        };
        assert!(
            book.hold_announcement(announcement(&own, 0, latest), None)
                .is_err()
        );
        assert!(book.announced(own.node_id()).is_none());
        assert_eq!(book.revision(), 1);
    }

    // spec: MWIR#stealth-secret-statements
    #[test]
    fn only_so_many_statements_of_a_secret_are_kept_to_pass_on() {
        let (state, mut book) = book();
        let one = identity(1);
        let limited: Vec<_> = (0..MAX_LIMITED_SECRETS as u64 + 4)
            .map(|number| limited_secret(&one, number))
            .collect();
        for signed in &limited {
            assert!(book.hold_limited_secret(signed.clone(), None).unwrap());
            assert!(!book.hold_limited_secret(signed.clone(), None).unwrap());
        }
        assert_eq!(book.limited_secrets.len(), MAX_LIMITED_SECRETS);

        let kept = &limited[limited.len() - MAX_LIMITED_SECRETS..];
        for book in [&book, &Book::open(state.clone()).unwrap()] {
            assert_eq!(book.passing_since(0, 0), kept);
        }
    }
}
