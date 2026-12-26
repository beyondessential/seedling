use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::{
    cbor,
    key::IdentityKey,
    state::MemoryState,
    statement::{AnnouncementNumber, SecretEnding, SecretStatement, Statement, sign_body},
};

fn identity(byte: u8) -> IdentityKey {
    IdentityKey::from_seed(&[byte; 32])
}

fn secret(byte: u8) -> StealthSecret {
    StealthSecret::from_bytes([byte; 32])
}

fn signed(signer: &IdentityKey, content: Content) -> Signed {
    Signed::by(signer, content)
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
    Signed {
        key: signer.public().clone(),
        statement: Statement::verify(&sign_body(signer, &body), signer.public()).unwrap(),
    }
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
    Signed {
        key: signer.public().clone(),
        statement: Statement::verify(&sign_body(signer, &body), signer.public()).unwrap(),
    }
}

fn admission(by: u8, of: u8, node_type: NodeType) -> Signed {
    let said = Membership {
        admits: vec![Admission {
            node: identity(of).node_id(),
            node_type,
            invited_by: None,
        }],
        ..Membership::default()
    };
    signed(&identity(by), Content::Membership(said))
}

/// What a host signer made from seed 100 has once it has admitted others, made
/// from seeds 1, 2 and on, and it holds no stealth secret yet.
fn saved(others: u8) -> Saved {
    let mut saved = Saved::default();
    saved.apply(&Change::Identities(vec![identity(100).node_id()]));
    for of in 1..=others {
        saved.apply(&Change::Statement(admission(
            100,
            of,
            NodeType::HOST_SIGNER,
        )));
        saved.apply(&Change::Heard {
            node: identity(of).node_id(),
            heard: Heard {
                at: Duration::ZERO,
                clock: None,
            },
        });
    }
    saved
}

fn book() -> (Arc<MemoryState>, Book) {
    let state = Arc::new(MemoryState::new(saved(2)));
    let book = Book::open(state.clone()).unwrap();
    (state, book)
}

impl Book {
    fn hold(&mut self, number: u64, byte: u8) -> Result<bool, StateError> {
        let held = HeldSecret {
            number,
            secret: secret(byte),
            signed: None,
        };
        self.hold_secret(held, None, None)
    }

    fn hear_one(&mut self, signed: Signed) -> bool {
        self.hold_announcements(vec![signed], None).unwrap()
    }

    fn hear_of(&mut self, heard: Vec<Signed>) -> Result<bool, StateError> {
        let changes = self.new_among(heard);
        let any = !changes.is_empty();
        let judging = Judging {
            changes,
            ..Judging::default()
        };
        self.judge(&identity(100), judging)?;
        Ok(any)
    }

    /// What is passed on besides membership statements.
    fn passing(&self, to: ConnectionNumber) -> Vec<Signed> {
        let mut passing = self.passing_between(0, u64::MAX, Some(to));
        passing.retain(|signed| !signed.statement.is_membership());
        passing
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
    let (_, mut book) = book();
    for (number, byte) in [(1, 7), (0, 1), (2, 9), (2, 3)] {
        assert!(book.hold(number, byte).unwrap());
    }
    assert_eq!(numbers(&book), [(2, 3), (2, 9), (1, 7), (0, 1)]);
    assert!(!book.hold(0, 1).unwrap());
}

// spec: MCON#rotation
#[test]
fn a_retired_secret_does_not_come_back() {
    let (state, mut book) = book();
    book.hold(0, 1).unwrap();
    book.hold(1, 2).unwrap();
    let not_to = [secret(2).id(), secret(3).id()];
    assert_eq!(
        book.retire(&not_to).unwrap(),
        0,
        "the current, and one not held"
    );
    assert_eq!(book.retire(&[secret(1).id()]).unwrap(), 1);
    assert!(!book.hold(0, 1).unwrap());
    assert_eq!(numbers(&book), [(1, 2)]);

    let mut book = Book::open(state).unwrap();
    assert!(!book.hold(0, 1).unwrap());
    assert_eq!(numbers(&book), [(1, 2)]);
}

// spec: MCON#rotation
#[test]
fn a_secret_is_outdated_once_every_node_has_a_later_one() {
    let (_, mut book) = book();
    let (one, two) = (identity(1), identity(2));
    for (number, byte) in [(0, 1), (1, 2), (1, 3)] {
        book.hold(number, byte).unwrap();
    }
    let latest = |number, byte| LatestSecret {
        number,
        id: secret(byte).id(),
    };
    assert_eq!(book.outdated(), []);

    let hold = |book: &mut Book, signed| assert!(book.hear_one(signed));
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
    let (state, mut book) = book();
    let one = identity(1);
    let latest = |number| LatestSecret {
        number,
        id: secret(1).id(),
    };
    let second = announcement(&one, 2, latest(2));
    assert!(book.hear_one(second.clone()));
    for signed in [second.clone(), announcement(&one, 1, latest(1))] {
        assert!(!book.hear_one(signed));
    }
    assert_eq!(
        book.announced(one.node_id())
            .map(|said| said.number.sequence),
        Some(2)
    );
    let book = Book::open(state).unwrap();
    assert_eq!(
        book.announced(one.node_id())
            .map(|said| said.number.sequence),
        Some(2)
    );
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
    assert!(book.hear_one(plain));
    for sequence in [2, 3] {
        let limited = limited_announcement(&one, sequence);
        assert!(book.hear_one(limited.clone()));
        for book in [&book, &Book::open(state.clone()).unwrap()] {
            assert_eq!(book.passing(0), std::slice::from_ref(&limited));
            assert_eq!(book.announced(one.node_id()).unwrap().number.sequence, 1);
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
    let held = HeldSecret {
        number: 1,
        secret: secret(1),
        signed: Some(signed(&one, content)),
    };
    book.hold_secret(held, Some(7), None).unwrap();
    assert_eq!(book.passing(7), []);
    assert_eq!(book.passing(8).len(), 1);
    assert_eq!(book.passing_between(book.revision(), u64::MAX, Some(8)), []);
}

#[test]
fn state_that_makes_no_sense_is_an_error() {
    let misplaced = || admission(100, 1, NodeType::HOST_SIGNER);
    let node = identity(1).node_id();
    let mut announced = saved(1);
    let held = HeldAnnouncement::after(None, misplaced());
    announced.announcements.insert(node, held);
    let mut seen = saved(1);
    seen.seen.insert(node, misplaced());
    for unreadable in [Saved::default(), announced, seen] {
        assert!(Book::open(Arc::new(MemoryState::new(unreadable))).is_err());
    }
}

/// Refuses to save anything once it is full.
#[derive(Default)]
struct Filling(AtomicBool);

impl State for Filling {
    fn load(&self) -> Result<Saved, StateError> {
        Ok(saved(2))
    }

    fn save(&self, _: &[Change]) -> Result<(), StateError> {
        match self.0.load(Ordering::Relaxed) {
            true => Err(StateError::save("no space left")),
            false => Ok(()),
        }
    }
}

#[test]
fn a_change_that_cannot_be_saved_changes_nothing() {
    let state = Arc::new(Filling::default());
    let mut book = Book::open(state.clone()).unwrap();
    state.0.store(true, Ordering::Relaxed);
    let own = identity(1);
    let (before, standing) = (book.revision(), book.standing(own.node_id()));
    assert!(book.raise_counter(own.node_id(), None).is_err());
    assert_eq!(book.counter(own.node_id()), 0);
    assert!(book.hold(0, 1).is_err());
    assert!(book.secrets().is_empty());
    let latest = LatestSecret {
        number: 0,
        id: secret(1).id(),
    };
    assert!(
        book.hold_announcements(vec![announcement(&own, 0, latest)], None)
            .is_err()
    );
    assert!(book.announced(own.node_id()).is_none());
    let departure = Membership::departure(own.node_id(), NodeType::HOST_SIGNER);
    let departure = signed(&own, Content::Membership(departure));
    assert!(book.hear_of(vec![departure]).is_err());
    assert_eq!(book.standing(own.node_id()), standing);
    assert_eq!(book.view(), &book.statements().seen_by(book.primary()));
    assert_eq!(book.revision(), before);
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
    assert_eq!(book.saved.limited_secrets.len(), MAX_LIMITED_SECRETS);

    let kept = &limited[limited.len() - MAX_LIMITED_SECRETS..];
    for book in [&book, &Book::open(state.clone()).unwrap()] {
        assert_eq!(book.passing(0), kept);
    }
}

fn ending(signer: &IdentityKey, bytes: &[u8]) -> Signed {
    let secrets = bytes.iter().map(|byte| secret(*byte).id()).collect();
    signed(signer, Content::SecretEnding(SecretEnding { secrets }))
}

// spec: MWIR#secret-endings
#[test]
fn an_ending_is_kept_while_it_can_be_of_use() {
    let (_, mut book) = book();
    let one = identity(1);
    book.hold(0, 200).unwrap();
    book.hold(1, 201).unwrap();
    let needed = ending(&one, &[200]);
    assert!(book.hold_ending(needed.clone(), None, None).unwrap());
    assert!(!book.hold_ending(needed.clone(), None, None).unwrap());
    let others = MAX_ENDINGS as u8 + 4;
    for byte in 0..others {
        assert!(book.hold_ending(ending(&one, &[byte]), None, None).unwrap());
    }
    let kept = book.passing(0);
    assert_eq!(kept.len(), MAX_ENDINGS + 1);
    assert_eq!(kept[0], needed, "whatever its age");
    let oldest = ending(&one, &[4]).id();
    assert_eq!(kept[1].id(), oldest, "the oldest of the rest go");

    let ended = book.ended();
    assert_eq!(book.retire(&ended).unwrap(), 1);
    assert_eq!(numbers(&book), [(1, 201)]);
    assert!(
        book.passing(0).contains(&needed),
        "others may not have it yet"
    );
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
#[test]
fn only_so_much_is_kept_of_what_nothing_vouches_for() {
    let (state, mut book) = book();
    let strangers = |nodes: std::ops::Range<u32>| -> Vec<Signed> {
        nodes
            .map(|node| {
                let mut of = [9; 32];
                of[..4].copy_from_slice(&node.to_be_bytes());
                let said = Membership {
                    admits: vec![Admission {
                        node: NodeId::from_bytes(of),
                        node_type: NodeType::DEVICE_MEMBER,
                        invited_by: None,
                    }],
                    ..Membership::default()
                };
                signed(&identity(50), Content::Membership(said))
            })
            .collect()
    };
    let before = book.passing_between(0, u64::MAX, None).len();
    let all = strangers(0..MAX_UNVOUCHED as u32 + 10);
    let (first, rest) = all.split_at(600);
    assert!(book.hear_of(first.to_vec()).unwrap());
    assert!(book.hear_of(rest.to_vec()).unwrap());
    for book in [&book, &Book::open(state.clone()).unwrap()] {
        let passing = book.passing_between(0, u64::MAX, None);
        assert_eq!(passing.len(), before + MAX_UNVOUCHED);
        assert!(!book.holds(all[9].id()));
        assert!(book.holds(all[10].id()));
    }

    // Once the signer is vouched for, they count and stay.
    let vouched = admission(100, 50, NodeType::HOST_SIGNER);
    assert!(book.hear_of(vec![vouched]).unwrap());
    assert_eq!(book.others().count(), 3 + MAX_UNVOUCHED);
    assert!(book.hear_of(all[..10].to_vec()).unwrap());
    assert!(book.holds(all[9].id()));

    let unknown = |number: u8| {
        let body = cbor::encode(|out| {
            out.map(3)?.u8(1)?.u8(200)?;
            out.u8(3)?.bytes(identity(1).node_id().as_bytes())?;
            out.u8(4)?.u8(number).map(drop)
        });
        let identity = identity(1);
        Signed {
            key: identity.public().clone(),
            statement: Statement::verify(&sign_body(&identity, &body), identity.public()).unwrap(),
        }
    };
    for number in 0..MAX_UNKNOWN as u8 + 3 {
        assert!(book.hear_of(vec![unknown(number)]).unwrap());
    }
    assert_eq!(book.passing(0).len(), MAX_UNKNOWN);
    assert!(!book.holds(unknown(2).id()) && book.holds(unknown(3).id()));
}

// spec: MTRU#dormant-node
// spec: MTRU#nodes-not-heard-from
#[tokio::test(start_paused = true)]
async fn a_node_is_dormant_after_thirty_days_of_running_unheard() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let (state, mut book) = book();
    let (one, two) = (identity(1), identity(2));
    let latest = LatestSecret {
        number: 0,
        id: secret(1).id(),
    };
    book.hold(0, 1).unwrap();
    book.hold(1, 2).unwrap();

    tokio::time::sleep(20 * DAY).await;
    book.look_for_dormant();
    assert!(!book.is_dormant(two.node_id()));
    assert!(book.hear_one(announcement(&one, 1, latest)));
    book.note_running().unwrap();
    // Time that it wasn't running doesn't count.
    drop(book);
    tokio::time::sleep(300 * DAY).await;
    let mut book = Book::open(state).unwrap();
    assert!(!book.is_dormant(two.node_id()));
    tokio::time::sleep(10 * DAY).await;
    book.look_for_dormant();
    assert!(book.is_dormant(two.node_id()) && !book.is_dormant(one.node_id()));
    assert!(book.standing(two.node_id()).trusted().is_some());

    // It holds a former secret open no longer, and is back once it is heard.
    assert_eq!(book.outdated(), []);
    let current = LatestSecret {
        number: 1,
        id: secret(2).id(),
    };
    assert!(book.hear_one(announcement(&one, 2, current)));
    assert_eq!(book.outdated(), [secret(1).id()]);
    assert!(book.hear_one(announcement(&two, 1, latest)));
    assert!(!book.is_dormant(two.node_id()));
    assert_eq!(book.outdated(), []);
}
