use std::ops::{Deref, DerefMut};

use super::*;
use crate::{
    cbor,
    key::IdentityKey,
    state::MemoryState,
    statement::{AnnouncementNumber, SecretEnding, SecretStatement, Statement, sign_body},
    testing::{admission, admits, id, identity},
};

fn secret(byte: u8) -> StealthSecret {
    StealthSecret::from_bytes([byte; 32])
}

fn latest(number: u64, byte: u8) -> LatestSecret {
    let id = secret(byte).id();
    LatestSecret { number, id }
}

/// A statement with this body, whatever is in it.
fn signed_body(signer: &IdentityKey, body: &[u8]) -> Signed {
    let encoded = sign_body(signer, body);
    Signed {
        key: signer.public().clone(),
        statement: Statement::verify(&encoded, signer.public()).unwrap(),
    }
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

fn limited_secret(signer: &IdentityKey, number: u64) -> Signed {
    let body = cbor::encode(|out| {
        out.map(5)?;
        out.u8(1)?.u8(2)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.u64(number)?;
        out.u8(5)?.bytes(secret(number as u8).as_bytes())?;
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
        let proposal = self.hearing(heard);
        assert!(self.take(proposal));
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
    let kept: Vec<_> = kept.iter().map(Signed::id).collect();
    for book in [&book, &book.again()] {
        assert_eq!(book.passing(0), kept);
    }
}

fn ending(signer: &IdentityKey, bytes: &[u8]) -> Signed {
    let secrets = bytes.iter().map(|byte| secret(*byte).id()).collect();
    Signed::by(signer, Content::SecretEnding(SecretEnding { secrets }))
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
    let others = MAX_ENDINGS as u8 + 4;
    for byte in 0..others {
        let held = book.hold_ending(ending(&one, &[byte]), None, None);
        assert!(book.take(held));
    }
    let kept = book.passing(0);
    assert_eq!(kept.len(), MAX_ENDINGS + 1);
    assert_eq!(kept[0], needed.id(), "whatever its age");
    let oldest = ending(&one, &[4]).id();
    assert_eq!(kept[1], oldest, "the oldest of the rest go");

    let retired = book.retire(&book.ended());
    assert!(book.take(retired));
    assert_eq!(numbers(&book), [(1, 201)]);
    assert!(
        book.passing(0).contains(&needed.id()),
        "others may not have it yet"
    );
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
#[test]
fn only_so_much_is_kept_of_what_nothing_vouches_for() {
    let mut book = book();
    let strangers = |nodes: std::ops::Range<u32>| -> Vec<Signed> {
        nodes
            .map(|node| {
                let mut of = [9; 32];
                of[..4].copy_from_slice(&node.to_be_bytes());
                let said = admits(NodeId::from_bytes(of), NodeType::DEVICE_MEMBER);
                Signed::by(&identity(50), Content::Membership(said))
            })
            .collect()
    };
    let before = book.passing_between(0, u64::MAX, None).len();
    let all = strangers(0..MAX_UNVOUCHED as u32 + 10);
    let (first, rest) = all.split_at(600);
    book.hear_of(first.to_vec());
    book.hear_of(rest.to_vec());
    for book in [&book, &book.again()] {
        let passing = book.passing_between(0, u64::MAX, None);
        assert_eq!(passing.len(), before + MAX_UNVOUCHED);
        assert!(!book.holds(all[9].id()));
        assert!(book.holds(all[10].id()));
    }

    // Once the signer is vouched for, they count and stay.
    let vouched = admission(100, 50, NodeType::HOST_SIGNER);
    book.hear_of(vec![vouched]);
    assert_eq!(book.others().count(), 3 + MAX_UNVOUCHED);
    book.hear_of(all[..10].to_vec());
    assert!(book.holds(all[9].id()));

    let unknown = |number: u8| {
        let body = cbor::encode(|out| {
            out.map(3)?.u8(1)?.u8(200)?;
            out.u8(3)?.bytes(id(1).as_bytes())?;
            out.u8(4)?.u8(number).map(drop)
        });
        signed_body(&identity(1), &body)
    };
    for number in 0..MAX_UNKNOWN as u8 + 3 {
        book.hear_of(vec![unknown(number)]);
    }
    assert_eq!(book.passing(0).len(), MAX_UNKNOWN);
    assert!(!book.holds(unknown(2).id()) && book.holds(unknown(3).id()));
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

// spec: MIDN#counters
#[test]
fn a_book_catches_up_with_what_another_process_has_saved() {
    let announced = announcement(&identity(3), 1, latest(1, 7));
    let removal = Membership {
        removes: vec![Removal {
            node: id(4),
            node_type: NodeType::HOST_SIGNER,
            reason: Some(Reason::Revoked),
        }],
        ..Membership::default()
    };
    let removal = Signed::by(&identity(3), Content::Membership(removal));
    let mut ahead = book();
    let (mut behind, mut reloading) = (book(), book());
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
