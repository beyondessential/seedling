use std::ops::{Deref, DerefMut};

use super::*;
use crate::{
    cbor,
    key::IdentityKey,
    state::MemoryState,
    statement::{AnnouncementNumber, SecretEnding, SecretStatement},
    testing::{
        admission, admission_of_later_type, admits, ending, id, identity, limited_secret,
        signed_body, unknown,
    },
};

mod limits;

fn secret(byte: u8) -> StealthSecret {
    StealthSecret::from_bytes([byte; 32])
}

fn latest(number: u64, byte: u8) -> LatestSecret {
    let id = secret(byte).id();
    LatestSecret { number, id }
}

fn announcement(signer: &IdentityKey, sequence: u64, latest: LatestSecret) -> Signed {
    Signed::by(
        signer,
        Content::Announcement(Announcement {
            number: AnnouncementNumber {
                counter: 1,
                sequence,
            },
            addresses: vec![],
            learned: vec![],
            names: vec![],
            description: None,
            latest_secret: latest,
        }),
    )
}

fn limited_announcement(signer: &IdentityKey, sequence: u64) -> Signed {
    let body = cbor::encode(|out| {
        out.map(9)?;
        out.u8(1)?.u8(3)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.array(2)?.u8(1)?.u64(sequence)?;
        out.u8(5)?.array(0)?;
        out.u8(6)?.u8(0)?;
        out.u8(7)?.bytes(&[0; 16])?;
        out.u8(9)?.array(0)?;
        out.u8(10)?.array(0)?;
        out.i8(-1)?.bool(true)?;
        Ok(())
    });
    signed_body(signer, &body)
}

/// What a host signer made from seed 100 has once it has admitted others, made
/// from seeds 1, 2 and on, and it holds no stealth secret yet.
fn saved(others: u8) -> Saved {
    let mut saved = Saved::default();
    saved.apply(&Change::Identities(vec![id(100)]));
    for of in 1..=others {
        saved.apply(&Change::Statement(admission(
            100,
            of,
            NodeType::HOST_SIGNER,
        )));
        saved.apply(&Change::Heard {
            node: id(of),
            heard: Heard {
                at: Duration::ZERO,
                clock: None,
            },
        });
    }
    saved
}

/// A book, and all that would have been saved of it.
struct Kept {
    saved: Saved,
    book: Book,
}

/// The book that is made of this when a node starts.
fn opened(saved: &Saved) -> Result<Book, StateError> {
    Book::open(Saved::load(&MemoryState::new(saved.clone()))?)
}

impl Deref for Kept {
    type Target = Book;

    fn deref(&self) -> &Book {
        &self.book
    }
}

impl DerefMut for Kept {
    fn deref_mut(&mut self) -> &mut Book {
        &mut self.book
    }
}

fn book() -> Kept {
    let saved = saved(2);
    let book = opened(&saved).unwrap();
    Kept { saved, book }
}

impl Kept {
    /// Take up what is proposed as though it had been saved, and say whether it
    /// was anything.
    fn take(&mut self, proposal: Proposal) -> bool {
        let is_something = !proposal.is_nothing();
        for change in proposal.changes() {
            self.saved.apply(change);
        }
        self.book.take_up(proposal);
        is_something
    }

    /// What is made of all this when the node next starts.
    fn again(&self) -> Self {
        let saved = self.saved.clone();
        let book = opened(&saved).unwrap();
        Self { saved, book }
    }

    fn hold(&mut self, number: u64, byte: u8) -> bool {
        let proposal = self.holding(number, byte);
        self.take(proposal)
    }

    fn hear_one(&mut self, signed: Signed) -> bool {
        let proposal = self.hold_announcements(vec![signed], None);
        self.take(proposal)
    }

    fn hear_of(&mut self, heard: Vec<Signed>) {
        let ids = heard.iter().map(Signed::id);
        let new: Vec<_> = ids.filter(|id| !self.holds(*id)).collect();
        let proposal = self.hearing(heard);
        let is_something = self.take(proposal);
        assert!(is_something || !new.iter().any(|id| self.holds(*id)));
    }

    fn raise(&mut self, identity: NodeId, overtaken_by: Option<u64>) -> u64 {
        let (proposal, counter) = self.raise_counter(identity, overtaken_by).unwrap();
        self.take(proposal);
        counter
    }
}

impl Book {
    fn holding(&self, number: u64, byte: u8) -> Proposal {
        let held = HeldSecret {
            number,
            secret: secret(byte),
            signed: None,
        };
        self.hold_secret(held, None, None)
    }

    fn hearing(&self, heard: Vec<Signed>) -> Proposal {
        let judging = Judging {
            changes: self.new_among(heard),
            ..Judging::default()
        };
        self.judge(&identity(100), judging)
    }

    /// What is passed on besides membership statements.
    fn passing(&self, to: ConnectionNumber) -> Vec<StatementId> {
        let mut passing = self.passing_between(0, u64::MAX, Some(to));
        passing.retain(|held| !held.is_membership());
        passing.iter().map(|held| held.id()).collect()
    }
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
    let mut book = book();
    for (number, byte) in [(1, 7), (0, 1), (2, 9), (2, 3)] {
        assert!(book.hold(number, byte));
    }
    assert_eq!(numbers(&book), [(2, 3), (2, 9), (1, 7), (0, 1)]);
    assert!(!book.hold(0, 1));
}

// spec: MCON#rotation
#[test]
fn a_retired_secret_does_not_come_back() {
    let mut book = book();
    book.hold(0, 1);
    book.hold(1, 2);
    let not_to = [secret(2).id(), secret(3).id()];
    let kept = book.retire(&not_to).is_nothing();
    assert!(kept, "the current, and one not held");
    let retired = book.retire(&[secret(1).id()]);
    assert!(book.take(retired));
    assert!(!book.hold(0, 1));
    assert_eq!(numbers(&book), [(1, 2)]);

    let mut book = book.again();
    assert!(!book.hold(0, 1));
    assert_eq!(numbers(&book), [(1, 2)]);
}

// spec: MCON#rotation
#[test]
fn a_secret_is_outdated_once_every_node_has_a_later_one() {
    let mut book = book();
    let (one, two) = (identity(1), identity(2));
    for (number, byte) in [(0, 1), (1, 2), (1, 3)] {
        book.hold(number, byte);
    }
    assert_eq!(book.outdated(), []);

    let hold = |book: &mut Kept, signed| assert!(book.hear_one(signed));
    hold(&mut book, announcement(&one, 1, latest(1, 2)));
    assert_eq!(book.outdated(), [], "nothing is known of the other");
    assert!(book.is_up_to_date(one.node_id()));

    // Of the two numbered 1, the one this node holds is the former.
    hold(&mut book, announcement(&two, 1, latest(1, 3)));
    assert_eq!(book.outdated(), [secret(1).id()]);
    assert!(!book.is_up_to_date(two.node_id()));

    // One not held here can't be put in order.
    hold(&mut book, announcement(&two, 2, latest(1, 9)));
    assert_eq!(book.outdated(), [secret(1).id()]);

    hold(&mut book, announcement(&two, 3, latest(1, 2)));
    assert_eq!(book.outdated(), [secret(3).id(), secret(1).id()]);

    // A node ahead of this one holds a later secret than any here.
    hold(&mut book, announcement(&two, 4, latest(2, 8)));
    assert_eq!(book.outdated(), [secret(3).id(), secret(1).id()]);
}

// spec: MCON#finding-peers
// spec: MWIR#announcements
#[test]
fn only_a_higher_announcement_replaces_one_held() {
    let mut book = book();
    let one = identity(1);
    let second = announcement(&one, 2, latest(2, 1));
    assert!(book.hear_one(second.clone()));
    for signed in [second.clone(), announcement(&one, 1, latest(1, 1))] {
        assert!(!book.hear_one(signed));
    }
    assert_eq!(
        book.announced(one.node_id())
            .map(|said| said.number.sequence),
        Some(2)
    );
    let book = book.again();
    assert_eq!(
        book.announced(one.node_id())
            .map(|said| said.number.sequence),
        Some(2)
    );
}

// spec: MWIR#unknown-fields
#[test]
fn a_limited_announcement_is_passed_on_and_not_acted_on() {
    let mut book = book();
    let one = identity(1);
    assert!(book.hear_one(announcement(&one, 1, latest(1, 1))));
    for sequence in [2, 3] {
        let limited = limited_announcement(&one, sequence);
        assert!(book.hear_one(limited.clone()));
        for book in [&book, &book.again()] {
            assert_eq!(book.passing(0), [limited.id()]);
            assert_eq!(book.announced(one.node_id()).unwrap().number.sequence, 1);
        }
    }

    // So is one of which no more than the number can be read.
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(3)?;
        out.u8(3)?.bytes(one.node_id().as_bytes())?;
        out.u8(4)?.array(2)?.u8(1)?.u8(4)?;
        out.i8(-1)?.bool(true).map(drop)
    });
    let bare = signed_body(&one, &body);
    assert!(book.hear_one(bare.clone()));
    for book in [&book, &book.again()] {
        assert_eq!(book.passing(0), [bare.id()]);
        assert_eq!(book.announced(one.node_id()).unwrap().number.sequence, 1);
    }
}

// spec: MWIR#mesh-key-statements
#[test]
fn a_counter_is_raised_at_random_and_leaps_when_overtaken() {
    let mut book = book();
    let own = id(1);
    let mut last = 0;
    for _ in 0..100 {
        let counter = book.raise(own, None);
        assert!((last + 1..=last + 65_536).contains(&counter));
        last = counter;
    }
    assert_eq!(book.again().counter(own), last);

    let leapt = book.raise(own, Some(1 << 40)) - (1 << 40);
    assert!(((1 << 32) + 1..=(1 << 32) + 65_536).contains(&leapt));

    assert!(matches!(
        book.raise_counter(own, Some(u64::MAX)),
        Err(CounterSpent)
    ));
}

#[test]
fn what_came_by_a_connection_is_not_sent_back_on_it() {
    let mut book = book();
    let one = identity(1);
    let content = Content::Secret(SecretStatement {
        number: 1,
        secret: secret(1),
    });
    let held = HeldSecret {
        number: 1,
        secret: secret(1),
        signed: Some(Signed::by(&one, content)),
    };
    let held = book.hold_secret(held, Some(7), None);
    assert!(book.take(held));
    assert_eq!(book.passing(7), []);
    assert_eq!(book.passing(8).len(), 1);
    assert_eq!(book.passing_between(book.revision(), u64::MAX, Some(8)), []);
}

// spec: MWIR#unknown-kinds
#[test]
fn a_kept_announcement_that_cannot_be_read_is_passed_over() {
    let announced = |signer: u8| {
        let mut saved = saved(2);
        for (signer, signed) in [
            (signer, unknown(&identity(signer), 1, 0)),
            (2, announcement(&identity(2), 1, latest(1, 1))),
        ] {
            let held = HeldAnnouncement::after(None, signed, Older::None);
            saved.announcements.insert(id(signer), held);
        }
        saved
    };
    let mut book = Kept {
        saved: announced(1),
        book: opened(&announced(1)).unwrap(),
    };
    assert_eq!(book.passing(0).len(), 1);
    assert!(book.announced(id(1)).is_none() && book.announced(id(2)).is_some());
    let next = announcement(&identity(1), 1, latest(1, 1));
    assert!(book.hear_one(next));
    assert!(book.again().announced(id(1)).is_some());

    assert!(opened(&announced(100)).is_err(), "it is the node's own");
}

#[test]
fn state_that_makes_no_sense_is_an_error() {
    let misplaced = || admission(100, 1, NodeType::HOST_SIGNER);
    let node = id(1);
    let mut announced = saved(1);
    let held = HeldAnnouncement::after(None, misplaced(), Older::None);
    announced.announcements.insert(node, held);
    let mut seen = saved(1);
    seen.seen.insert(node, misplaced());
    for unreadable in [Saved::default(), announced, seen] {
        assert!(opened(&unreadable).is_err());
    }
}

// spec: MPRC#mesh-directory-contents
#[test]
fn a_proposal_that_is_dropped_changes_nothing() {
    let book = book();
    let own = identity(1);
    let (before, standing) = (book.revision(), book.standing(own.node_id()));
    let departure = Membership::departure(own.node_id(), NodeType::HOST_SIGNER);
    let departure = Signed::by(&own, Content::Membership(departure));
    let announced = vec![announcement(&own, 0, latest(0, 1))];
    for proposal in [
        book.raise_counter(own.node_id(), None).unwrap().0,
        book.holding(0, 1),
        book.hold_announcements(announced, None),
        book.hearing(vec![departure]),
        book.leave(id(7), &Asker::NOBODY),
    ] {
        assert!(!proposal.is_nothing());
        drop(proposal);
        assert_eq!(book.counter(own.node_id()), 0);
        assert!(book.secrets().is_empty());
        assert!(book.announced(own.node_id()).is_none());
        assert_eq!(book.standing(own.node_id()), standing);
        assert_eq!(book.view(), &book.statements().seen_by(book.primary()));
        assert_eq!(book.revision(), before);
        assert!(!book.has_left());
    }
}

// spec: MWIR#stealth-secret-statements
#[test]
fn only_so_many_statements_of_a_secret_are_kept_to_pass_on() {
    let mut book = book();
    let one = identity(1);
    let limited: Vec<_> = (0..MAX_LIMITED_SECRETS as u64 + 4)
        .map(|number| limited_secret(&one, number))
        .collect();
    for signed in &limited {
        let held = book.hold_limited_secret(signed.clone(), None);
        assert!(book.take(held));
        assert!(book.hold_limited_secret(signed.clone(), None).is_nothing());
    }
    assert_eq!(book.saved.limited_secrets.len(), MAX_LIMITED_SECRETS);

    let kept = &limited[limited.len() - MAX_LIMITED_SECRETS..];
    let kept: BTreeSet<_> = kept.iter().map(Signed::id).collect();
    for book in [&book, &book.again()] {
        assert_eq!(BTreeSet::from_iter(book.passing(0)), kept);
    }

    // What came first is no more likely to be kept.
    for signed in &limited[..4] {
        assert!(book.hold_limited_secret(signed.clone(), None).is_nothing());
    }
}

// spec: MWIR#secret-endings
#[test]
fn an_ending_is_kept_while_it_can_be_of_use() {
    let mut book = book();
    let one = identity(1);
    book.hold(0, 200);
    book.hold(1, 201);
    let needed = ending(&one, &[200]);
    let held = book.hold_ending(needed.clone(), None, None);
    assert!(book.take(held));
    assert!(book.hold_ending(needed.clone(), None, None).is_nothing());
    let spent = |number: u16| {
        let mut named = [7; SecretId::LEN];
        named[..2].copy_from_slice(&number.to_be_bytes());
        let secrets = vec![SecretId::from_bytes(named)];
        Signed::by(&one, Content::SecretEnding(SecretEnding { secrets }))
    };
    let others: Vec<_> = (0..MAX_ENDINGS as u16 + 20).map(spent).collect();
    for ending in &others {
        let held = book.hold_ending(ending.clone(), None, None);
        book.take(held);
    }
    let mut first: Vec<_> = others.iter().map(Signed::id).collect();
    first.sort();
    first.truncate(MAX_ENDINGS);
    let mut expected = BTreeSet::from_iter(first.clone());
    expected.insert(needed.id());
    assert_eq!(BTreeSet::from_iter(book.passing(0)), expected);

    // It is spent by being acted on, and then has to be among the first as well.
    // Others may not have it yet, so it is still passed on.
    let retired = book.retire(&book.ended());
    assert!(book.take(retired));
    assert_eq!(numbers(&book), [(1, 201)]);
    assert!(book.passing(0).contains(&needed.id()));
    let held = book.held([id(1), id(2)]).map(|(_, id)| id);
    let held: BTreeSet<_> = held
        .filter(|id| !book.statement(*id).is_some_and(|held| held.is_membership()))
        .collect();
    first.push(needed.id());
    first.sort();
    first.truncate(MAX_ENDINGS);
    assert_eq!(held, BTreeSet::from_iter(first));
    let saved: BTreeSet<_> = book.again().endings().map(|(id, _)| id).collect();
    assert_eq!(saved, held);
}

// spec: MWIR#announcements
#[test]
fn of_two_announcements_with_one_number_the_first_by_id_is_kept() {
    let one = identity(1);
    let both = [5, 6].map(|byte| announcement(&one, 1, latest(1, byte)));
    let first = both.iter().map(Signed::id).min().unwrap();
    for order in [[0, 1], [1, 0]] {
        let mut book = book();
        for which in order {
            let held = book.hold_announcements(vec![both[which].clone()], None);
            book.take(held);
        }
        assert_eq!(book.passing(0), [first]);
    }
}

// spec: MWIR#membership-statements
// spec: MWIR#held-statements
// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn an_unread_node_is_heard_from_and_holds_up_the_end_of_a_secret() {
    let mut book = book();
    book.hear_of(vec![admission_of_later_type(&identity(1), 70)]);
    assert!(book.standing(id(70)).trusted().is_none());
    assert_eq!(book.others_and_unread().last(), Some(id(70)));
    book.hold(0, 1);
    book.hold(1, 2);
    let has_latest = |signer| announcement(&identity(signer), 1, latest(1, 2));
    for signer in [1, 2] {
        assert!(book.hear_one(has_latest(signer)));
    }
    assert_eq!(book.outdated(), []);
    let of_unread = has_latest(70);
    assert!(book.hear_one(of_unread.clone()));
    assert_eq!(book.outdated(), [secret(1).id()]);
    assert!(book.passing(0).contains(&of_unread.id()));

    // It goes dormant as any other would.
    let after = announcement(&identity(70), 2, latest(0, 1));
    assert!(book.hear_one(after));
    assert_eq!(book.outdated(), []);
    tokio::time::sleep(DORMANT_AFTER).await;
    for signer in [1, 2] {
        assert!(book.hear_one(announcement(&identity(signer), 2, latest(1, 2))));
    }
    book.look_for_dormant();
    assert!(book.is_dormant(id(70)));
    assert_eq!(book.outdated(), [secret(1).id()]);
}

// spec: MWIR#held-statements
#[test]
fn an_announcement_is_passed_on_only_while_its_signer_belongs() {
    let mut book = book();
    let said = announcement(&identity(1), 1, latest(0, 1));
    assert!(book.hear_one(said.clone()));
    assert!(book.passing(0).contains(&said.id()));
    let held = |book: &Kept| {
        let mut held = book.held([id(100), id(2)]);
        held.any(|(_, held)| held == said.id())
    };
    assert!(held(&book));
    let removal = Membership {
        removes: vec![Removal {
            reason: Some(Reason::Revoked),
            ..Removal::new(id(1), NodeType::HOST_SIGNER)
        }],
        ..Membership::default()
    };
    book.hear_of(vec![Signed::by(
        &identity(100),
        Content::Membership(removal),
    )]);
    assert!(!book.passing(0).contains(&said.id()));
    assert!(!held(&book));
}

// spec: MTRU#dormant-node
// spec: MTRU#nodes-not-heard-from
#[tokio::test(start_paused = true)]
async fn a_node_is_dormant_after_thirty_days_of_running_unheard() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let mut book = book();
    let (one, two) = (identity(1), identity(2));
    book.hold(0, 1);
    book.hold(1, 2);

    tokio::time::sleep(20 * DAY).await;
    book.look_for_dormant();
    assert!(!book.is_dormant(two.node_id()));
    assert!(book.hear_one(announcement(&one, 1, latest(0, 1))));
    let ran = book.note_running();
    book.take(ran);
    // Time that it wasn't running doesn't count.
    tokio::time::sleep(300 * DAY).await;
    let mut book = book.again();
    assert!(!book.is_dormant(two.node_id()));
    tokio::time::sleep(10 * DAY).await;
    book.look_for_dormant();
    assert!(book.is_dormant(two.node_id()) && !book.is_dormant(one.node_id()));
    assert!(book.standing(two.node_id()).trusted().is_some());

    // It holds a former secret open no longer, and is back once it is heard.
    assert_eq!(book.outdated(), []);
    assert!(book.hear_one(announcement(&one, 2, latest(1, 2))));
    assert_eq!(book.outdated(), [secret(1).id()]);
    assert!(book.hear_one(announcement(&two, 1, latest(0, 1))));
    assert!(!book.is_dormant(two.node_id()));
    assert_eq!(book.outdated(), []);
}

// spec: MTRU#dormant-node
#[tokio::test(start_paused = true)]
async fn a_node_is_not_dormant_once_it_is_removed() {
    let mut book = book();
    tokio::time::sleep(DORMANT_AFTER).await;
    book.look_for_dormant();
    assert!(book.is_dormant(id(1)));
    let removal = Membership {
        removes: vec![Removal {
            reason: Some(Reason::Revoked),
            ..Removal::new(id(1), NodeType::HOST_SIGNER)
        }],
        ..Membership::default()
    };
    let removal = Signed::by(&identity(100), Content::Membership(removal));
    book.hear_of(vec![removal]);
    assert!(!book.is_dormant(id(1)));
}

// spec: MIDN#counters
#[test]
fn a_book_catches_up_with_what_another_process_has_saved() {
    let announced = announcement(&identity(3), 1, latest(1, 7));
    let removal = Membership {
        removes: vec![Removal {
            reason: Some(Reason::Revoked),
            ..Removal::new(id(4), NodeType::HOST_SIGNER)
        }],
        ..Membership::default()
    };
    let removal = Signed::by(&identity(3), Content::Membership(removal));
    let mut ahead = book();
    let (mut behind, mut reloading) = (ahead.again(), ahead.again());
    let before = ahead.saved.clone();
    let mut changes = Vec::new();
    for proposal in [
        ahead.hearing(vec![
            admission(3, 4, NodeType::HOST_SIGNER),
            admission(100, 3, NodeType::HOST_SIGNER),
        ]),
        ahead.hold_announcements(vec![announced.clone()], None),
        ahead.holding(1, 7),
    ] {
        changes.extend(proposal.changes().to_vec());
        ahead.take(proposal);
    }
    let removed = ahead.hearing(vec![removal.clone()]);
    changes.extend(removed.changes().to_vec());
    ahead.take(removed);
    assert_ne!(ahead.saved, before);

    let revisions = [behind.revision(), reloading.revision()];
    behind.catch_up(&changes);
    reloading
        .catch_up_with(Saved::load(&MemoryState::new(ahead.saved.clone())).unwrap())
        .unwrap();
    let passed_on = |book: &Book, after| -> BTreeSet<_> {
        let passing = book.passing_between(after, u64::MAX, None);
        passing.iter().map(|held| held.id()).collect()
    };
    for (book, before) in [&behind, &reloading].into_iter().zip(revisions) {
        assert_eq!(book.view().trusted(), ahead.view().trusted());
        assert_eq!(passed_on(book, 0), passed_on(&ahead, 0));
        let new = passed_on(book, before);
        assert!(new.contains(&announced.id()) && new.contains(&removal.id()));
        assert!(new.len() < passed_on(book, 0).len(), "the rest is not new");
        assert_eq!(numbers(book), numbers(&ahead));
    }
}

// spec: MTRU#nodes-not-heard-from
#[tokio::test(start_paused = true)]
async fn how_long_a_node_has_been_running_never_goes_back() {
    let mut book = book();
    tokio::time::sleep(Duration::from_secs(100)).await;
    book.catch_up(&[Change::Ran(Duration::from_secs(5_000))]);
    assert_eq!(book.ran(), Duration::from_secs(5_000));
    tokio::time::sleep(Duration::from_secs(1)).await;
    book.catch_up(&[Change::Ran(Duration::from_secs(300))]);
    assert_eq!(book.ran(), Duration::from_secs(5_001));
}

// spec: MWIR#signed-statements
#[test]
fn what_a_node_holds_of_its_own_is_not_signed_again() {
    let own = |book: &Kept| -> BTreeSet<_> {
        let held = book.saved.statements.values();
        let held = held.filter(|(_, signed)| signed.statement.signer() == id(100));
        held.map(|(_, signed)| signed.clone().id()).collect()
    };
    let one = |said| Signed::by(&identity(1), Content::Membership(said));
    let said = one(Membership {
        removes: vec![Removal::new(id(6), NodeType::DEVICE_MEMBER)],
        ..admits(id(5), NodeType::DEVICE_MEMBER)
    });
    let left = one(Membership::departure(id(1), NodeType::HOST_SIGNER));
    let before = book();
    let mut ahead = before.again();
    ahead.hear_of(vec![said.clone()]);
    ahead.hear_of(vec![left.clone()]);
    let taken: Vec<_> = own(&ahead).difference(&own(&before)).copied().collect();
    let [taken] = taken[..] else {
        panic!("{taken:?}");
    };
    let taken = ahead.saved.statements[&taken].1.clone();

    // Restored from a copy, it is given back what it signed since.
    for given in [
        vec![said.clone(), left.clone(), taken.clone()],
        vec![taken.clone(), said, left],
    ] {
        let mut restored = before.again();
        restored.hear_of(given);
        assert_eq!(own(&restored), own(&ahead));
    }

    for (book, changes) in [
        (&ahead, vec![]),
        (&before, vec![Change::Statement(taken.clone())]),
    ] {
        let given = changes.len();
        let judging = Judging {
            changes,
            says: vec![taken.statement.membership().unwrap().clone()],
            ..Judging::default()
        };
        let proposal = book.judge(&identity(100), judging);
        let changes = proposal.changes().iter();
        let statements = changes.filter(|change| matches!(change, Change::Statement(_)));
        assert_eq!(statements.count(), given);
    }
}
