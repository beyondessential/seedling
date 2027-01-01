use super::*;
use crate::{
    book::limits::{MAX_BY_MEMBER, MAX_BY_UNREAD, MAX_UNKNOWN, MAX_UNKNOWN_EACH, MAX_UNVOUCHED},
    statement::{Admission, MAX_LIMITED_LEN, MAX_NAMED, UnknownFields},
    testing::{admits, renewed},
    trust::{Choices, WORKED_OUT},
};

fn admission_by(signer: &IdentityKey, node: u32) -> Signed {
    let mut of = [9; 32];
    of[..4].copy_from_slice(&node.to_be_bytes());
    let said = admits(NodeId::from_bytes(of), NodeType::DEVICE_MEMBER);
    Signed::by(signer, Content::Membership(said))
}

fn first_ids(signed: &[Signed], most: usize) -> BTreeSet<StatementId> {
    let ids: BTreeSet<_> = signed.iter().map(Signed::id).collect();
    ids.into_iter().take(most).collect()
}

impl Kept {
    /// What is held of these.
    fn held_of(&self, signed: &[Signed]) -> BTreeSet<StatementId> {
        let ids = signed.iter().map(Signed::id);
        ids.filter(|id| self.holds(*id)).collect()
    }

    /// Hear of these at once and in both orders, which are to come to the same.
    fn hear_together_or_not(signed: &[Signed], of: impl Fn() -> Self) -> Self {
        let (mut together, mut forwards, mut backwards) = (of(), of(), of());
        together.hear_of(signed.to_vec());
        for one in signed {
            forwards.hear_of(vec![one.clone()]);
        }
        for one in signed.iter().rev() {
            backwards.hear_of(vec![one.clone()]);
        }
        for book in [&forwards, &backwards] {
            assert_eq!(book.held_of(signed), together.held_of(signed));
        }
        together
    }

    /// Hear of these in two orders, which are to come to the same.
    fn hear_in_any_order(signed: &[Signed], most: usize, of: impl Fn() -> Self) -> Self {
        let (mut forwards, mut backwards) = (of(), of());
        for some in signed.chunks(50) {
            forwards.hear_of(some.to_vec());
        }
        for some in signed.rchunks(70) {
            backwards.hear_of(some.to_vec());
        }
        let kept = first_ids(signed, most);
        for book in [&forwards, &backwards, &forwards.again()] {
            assert_eq!(book.held_of(signed), kept);
        }
        forwards
    }
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#signed-statements
#[test]
fn only_so_much_is_kept_of_what_nothing_vouches_for() {
    let stranger = identity(50);
    let all: Vec<_> = (0..MAX_UNVOUCHED as u32 + 10)
        .map(|node| admission_by(&stranger, node))
        .collect();
    let mut book = Kept::hear_in_any_order(&all, MAX_UNVOUCHED, book);
    let kept = first_ids(&all, MAX_UNVOUCHED);
    let (held, over): (Vec<_>, Vec<_>) = all.into_iter().partition(|all| kept.contains(&all.id()));
    let before = book.revision();
    book.hear_of(over.clone());
    assert_eq!(book.revision(), before, "there is nothing new to pass on");

    // Once the signer is vouched for, they count and stay.
    let vouched = admission(100, 50, NodeType::HOST_SIGNER);
    book.hear_of(vec![vouched]);
    assert_eq!(book.others().count(), 3 + held.len());
    book.hear_of(over.clone());
    assert_eq!(book.held_of(&over).len(), over.len());
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#admission-grants
#[test]
fn what_another_mesh_has_said_is_all_kept_by_a_node_that_joins_it() {
    let mut book = book();
    let all: Vec<_> = (0..MAX_UNVOUCHED as u32 + 10)
        .map(|node| admission_by(&identity(50), node))
        .collect();
    let judging = Judging {
        changes: book.new_among(all.clone()),
        says: vec![admits(id(50), NodeType::HOST_SIGNER)],
        ..Judging::default()
    };
    let proposal = book.judge(&identity(100), judging);
    book.take(proposal);
    assert_eq!(book.held_of(&all).len(), all.len());
}

// spec: MWIR#kept-membership-statements
#[test]
fn a_device_member_is_kept_to_few_statements_and_its_departure_comes_first() {
    let phone = identity(60);
    let trusting = || {
        let mut book = book();
        book.hear_of(vec![admission(100, 60, NodeType::DEVICE_MEMBER)]);
        book
    };
    let all: Vec<_> = (0..MAX_BY_MEMBER as u32 + 10)
        .map(|node| admission_by(&phone, node))
        .collect();
    let mut book = Kept::hear_in_any_order(&all, MAX_BY_MEMBER, trusting);
    let departure = Membership::departure(phone.node_id(), NodeType::DEVICE_MEMBER);
    let departure = Signed::by(&phone, Content::Membership(departure));
    book.hear_of(vec![departure.clone()]);
    assert!(book.holds(departure.id()));
    assert_eq!(book.held_of(&all), first_ids(&all, MAX_BY_MEMBER - 1));
}

/// An admission of a host signer with a limit on it that isn't known here.
fn limited_admission(signer: &IdentityKey, of: u8) -> Signed {
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(4)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.array(1)?;
        out.map(3)?.u8(1)?.bytes(id(of).as_bytes())?;
        out.u8(2)?.u8(1)?.i8(-1)?.bool(true)?;
        out.u8(5)?.array(0).map(drop)
    });
    signed_body(signer, &body)
}

/// A later version can let in a host by an admission that isn't known here.
// spec: MWIR#kept-membership-statements
// spec: MWIR#membership-statements
#[test]
fn a_host_that_is_unread_is_not_kept_to_few_statements_by_a_device() {
    let host = identity(70);
    let trusting = || {
        let mut book = book();
        book.hear_of(vec![
            limited_admission(&identity(1), 70),
            admission(1, 60, NodeType::DEVICE_SIGNER),
            admission(60, 70, NodeType::DEVICE_MEMBER),
        ]);
        book
    };
    let all: Vec<_> = (0..MAX_BY_MEMBER as u32 + 10)
        .map(|node| admission_by(&host, node))
        .collect();
    Kept::hear_in_any_order(&all, all.len(), trusting);
}

/// Whatever a device signer calls it, and however long ago it was removed.
// spec: MWIR#kept-membership-statements
// spec: MWIR#membership-statements
#[test]
fn a_node_of_a_later_type_is_not_kept_to_few_statements_by_a_device() {
    let node = identity(70);
    let trusting = || {
        let mut book = book();
        book.hear_of(vec![
            admission_of_later_type(&identity(1), 70),
            admission(1, 60, NodeType::DEVICE_SIGNER),
            admission(60, 70, NodeType::DEVICE_MEMBER),
        ]);
        book
    };
    let all: Vec<_> = (0..MAX_BY_UNREAD as u32 + 10)
        .map(|other| admission_by(&node, other))
        .collect();
    let book = Kept::hear_in_any_order(&all, MAX_BY_UNREAD, trusting);
    assert_eq!(book.standing(node.node_id()), Standing::Unknown);
    assert_eq!(book.others().count(), 3, "the hosts and the device signer");
    assert_eq!(book.unread_others().count(), 1 + MAX_BY_UNREAD);
}

/// This node's own removal of the first of the hosts.
fn revocation_of_host() -> Signed {
    let removal = Removal {
        reason: Some(Reason::Revoked),
        ..Removal::new(id(1), NodeType::HOST_SIGNER)
    };
    let said = Membership {
        removes: vec![removal],
        ..Membership::default()
    };
    Signed::by(&identity(100), Content::Membership(said))
}

/// What a host that has been removed calls a device signer takes nothing from what
/// that signer has to say.
// spec: MWIR#kept-membership-statements
#[test]
fn a_removed_host_puts_no_limit_on_what_a_device_signer_says() {
    let trusting = || {
        let mut book = book();
        book.hear_of(vec![
            admission(100, 60, NodeType::DEVICE_SIGNER),
            limited_admission(&identity(1), 60),
            revocation_of_host(),
        ]);
        assert_eq!(
            book.standing(id(60)),
            Standing::Trusted(NodeType::DEVICE_SIGNER)
        );
        book
    };
    let all: Vec<_> = (0..MAX_BY_UNREAD as u32 + 10)
        .map(|node| admission_by(&identity(60), node))
        .collect();
    Kept::hear_in_any_order(&all, all.len(), trusting);
}

/// What a host that has been removed calls a device signer takes nothing from what
/// those that it let in have to say either.
// spec: MWIR#kept-membership-statements
#[test]
fn a_removed_host_puts_no_limit_on_those_that_a_device_signer_let_in() {
    let (signer, unread) = (identity(60), identity(200));
    // What strangers say all sorts ahead of it, so it would be let go of with theirs.
    let departures = (61..71).map(|phone| {
        let departure = Membership::departure(id(phone), NodeType::DEVICE_MEMBER);
        let signed = Signed::by(&identity(phone), Content::Membership(departure));
        (phone, signed)
    });
    let (phone, departure) = departures.max_by_key(|(_, signed)| signed.id()).unwrap();
    let of_signer: Vec<_> = (0..MAX_BY_MEMBER as u32 + 10)
        .map(|node| admission_by(&signer, node))
        .collect();
    let strangers: Vec<_> = (0..)
        .map(|node| admission_by(&identity(50), node))
        .filter(|said| said.id() < departure.id())
        .take(MAX_UNVOUCHED + 10)
        .collect();
    let kept = first_ids(&strangers, MAX_UNVOUCHED);
    let of_unread = (0..).map(|node| admission_by(&unread, node));
    let of_unread = of_unread.filter(|said| said.id() > departure.id());
    let of_unread: Vec<_> = of_unread.take(1).collect();

    let called = [
        admission(1, 60, NodeType::HOST_MEMBER),
        limited_admission(&identity(1), 60),
    ];
    for called in called {
        let mut all = vec![
            admission(100, 60, NodeType::DEVICE_SIGNER),
            called,
            revocation_of_host(),
            admission(60, phone, NodeType::DEVICE_MEMBER),
            admission_of_later_type(&signer, 200),
            departure.clone(),
        ];
        let first = all.len();
        all.extend(of_signer.iter().chain(&of_unread).cloned());
        let others = all.len();
        all.extend(strangers.iter().cloned());
        let (mut together, mut forwards, mut backwards) = (book(), book(), book());
        together.hear_of(all.clone());
        for some in all.chunks(50) {
            forwards.hear_of(some.to_vec());
        }
        for some in all.rchunks(70) {
            backwards.hear_of(some.to_vec());
        }
        // What was let go of before its signer was heard of is sent again.
        backwards.hear_of(all.clone());
        for book in [together, forwards, backwards] {
            assert_eq!(book.held_of(&all[..first]).len(), first);
            assert_eq!(book.held_of(&all[first..others]).len(), others - first);
            assert_eq!(book.held_of(&strangers), kept);
        }
    }
}

/// A host that has been removed can call a phone something that isn't known here.
// spec: MWIR#kept-membership-statements
#[test]
fn a_removed_host_leaves_a_device_member_room_to_say_that_it_has_left() {
    let phone = identity(61);
    let trusting = || {
        let mut book = book();
        book.hear_of(vec![
            admission(100, 60, NodeType::DEVICE_SIGNER),
            admission(60, 61, NodeType::DEVICE_MEMBER),
            admission_of_later_type(&identity(1), 61),
            revocation_of_host(),
        ]);
        let standing = book.standing(phone.node_id());
        assert_eq!(standing, Standing::Trusted(NodeType::DEVICE_MEMBER));
        book
    };
    let all: Vec<_> = (0..MAX_BY_UNREAD as u32 + 10)
        .map(|node| admission_by(&phone, node))
        .collect();
    let mut book = Kept::hear_in_any_order(&all, MAX_BY_UNREAD, trusting);
    let departure = Membership::departure(phone.node_id(), NodeType::DEVICE_MEMBER);
    let departure = Signed::by(&phone, Content::Membership(departure));
    book.hear_of(vec![departure.clone()]);
    assert!(book.holds(departure.id()));
}

/// What `signer` says to admit all of these.
fn admission_of_all(signer: &IdentityKey, nodes: impl IntoIterator<Item = NodeId>) -> Signed {
    let admits = nodes
        .into_iter()
        .map(|node| Admission::new(node, NodeType::DEVICE_MEMBER));
    let said = Membership {
        admits: admits.collect(),
        ..Membership::default()
    };
    Signed::by(signer, Content::Membership(said))
}

/// A book to which a signer has admitted each of these by an admission that it
/// can't read.
fn book_with_unread(nodes: &[u8]) -> Kept {
    let mut book = book();
    let admissions = nodes
        .iter()
        .map(|node| admission_of_later_type(&identity(1), *node));
    book.hear_of(admissions.collect());
    book
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
#[test]
fn nodes_that_an_unread_one_makes_up_share_one_limit() {
    let made_up: Vec<_> = (71..76).map(identity).collect();
    let trusting = || {
        let mut book = book_with_unread(&[70]);
        let admitted = made_up.iter().map(IdentityKey::node_id);
        book.hear_of(vec![admission_of_all(&identity(70), admitted)]);
        book
    };
    let each = MAX_BY_UNREAD as u32 / 4;
    let said = |say: fn(&IdentityKey, u32) -> Signed| -> Vec<_> {
        let by = |signer| (0..each).map(move |number| say(signer, number));
        made_up.iter().flat_map(by).collect()
    };
    let admissions = said(admission_by);
    Kept::hear_in_any_order(&admissions, MAX_BY_UNREAD, trusting);
    let unknown = said(|signer, number| unknown(signer, number, 0));
    Kept::hear_in_any_order(&unknown, MAX_UNKNOWN_EACH, trusting);

    // The one that made them up still has limits of its own.
    let own: Vec<_> = (0..each)
        .map(|node| admission_by(&identity(70), node))
        .collect();
    let mut book = trusting();
    book.hear_of(admissions);
    book.hear_of(own.clone());
    assert_eq!(book.held_of(&own).len(), own.len());
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
#[test]
fn a_node_unread_through_two_is_not_crowded_out_by_one_of_them() {
    let (shared, made_up) = (identity(71), identity(72));
    let mut book = book_with_unread(&[70, 80]);
    book.hear_of(vec![
        admission_of_all(&identity(80), [shared.node_id()]),
        admission_of_all(&identity(70), [shared.node_id(), made_up.node_id()]),
    ]);
    let said: Vec<_> = (0..40)
        .flat_map(|number| [admission_by(&shared, number), unknown(&shared, number, 0)])
        .collect();
    book.hear_of(said.clone());
    let flood = (0..MAX_BY_UNREAD as u32)
        .flat_map(|number| [admission_by(&made_up, number), unknown(&made_up, number, 0)]);
    let flood: Vec<_> = flood.collect();
    book.hear_of(flood.clone());
    assert!(book.held_of(&flood).len() < flood.len());
    assert_eq!(book.held_of(&said).len(), said.len());
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#signed-statements
#[test]
fn letting_go_of_an_admission_lets_go_of_nothing_else() {
    let numbered = |number: u32| {
        let mut seed = [7; 32];
        seed[..4].copy_from_slice(&number.to_be_bytes());
        IdentityKey::from_seed(&seed)
    };
    let admitted = identity(71);
    let mut all: Vec<_> = (0..MAX_BY_UNREAD as u32 + 1)
        .map(|number| {
            (
                admission_of_all(&admitted, [numbered(number).node_id()]),
                number,
            )
        })
        .collect();
    all.sort_by_key(|(signed, _)| signed.id());
    // The one too many is what makes another node unread, which also has
    // something to say.
    let (_, last) = all[MAX_BY_UNREAD];
    let mut all: Vec<_> = all.into_iter().map(|(signed, _)| signed).collect();
    let expected: BTreeSet<_> = all[..MAX_BY_UNREAD].iter().map(Signed::id).collect();
    let said = admission_by(&numbered(last), 0);
    all.push(said.clone());

    let trusting = || {
        let mut book = book_with_unread(&[70]);
        book.hear_of(vec![admission_of_all(&identity(70), [admitted.node_id()])]);
        book
    };
    let (mut together, mut forwards, mut backwards) = (trusting(), trusting(), trusting());
    together.hear_of(all.clone());
    all.chunks(50)
        .for_each(|some| forwards.hear_of(some.to_vec()));
    all.rchunks(70)
        .for_each(|some| backwards.hear_of(some.to_vec()));
    for book in [&mut together, &mut forwards, &mut backwards] {
        // Peers go on sending what isn't kept.
        for _ in 0..2 {
            book.hear_of(all.clone());
            let mut held = book.held_of(&all);
            assert!(
                held.remove(&said.id()),
                "nothing else vouches for its signer"
            );
            assert_eq!(held, expected);
        }
    }
}

// spec: MTRU#nodes-not-heard-from
#[test]
fn nothing_is_noted_of_nodes_whose_admissions_are_not_kept() {
    let mut book = book_with_unread(&[70]);
    let all: Vec<_> = (0..MAX_BY_UNREAD as u32 + 10)
        .map(|node| admission_by(&identity(70), node))
        .collect();
    book.hear_of(all);
    // The node itself is never one that an admission is needed for.
    let noted: BTreeSet<_> = book.saved.heard.keys().copied().collect();
    assert_eq!(noted, book.view().known().collect());
}

// spec: MWIR#unknown-kinds
#[test]
fn only_so_much_is_kept_of_kinds_not_known_here() {
    let (known, stranger) = (identity(1), identity(50));
    for (signer, most) in [(&known, MAX_UNKNOWN_EACH), (&stranger, MAX_UNKNOWN)] {
        let all: Vec<_> = (0..most as u32 + 10)
            .map(|number| unknown(signer, number, 0))
            .collect();
        let mut book = Kept::hear_in_any_order(&all, most, book);
        let long = unknown(signer, 0, MAX_LIMITED_LEN);
        book.hear_of(vec![long.clone()]);
        assert!(!book.holds(long.id()));
    }
}

// spec: MWIR#unknown-kinds
#[test]
fn of_an_unknown_kind_about_one_thing_the_highest_number_is_kept() {
    let signer = identity(1);
    let (older, newer) = (renewed(&signer, 1, 1, 0), renewed(&signer, 1, 2, 0));
    let other = renewed(&signer, 2, 1, 0);
    let same = [0, 1].map(|said| renewed(&signer, 3, 7, said));
    let first = same.iter().map(Signed::id).min().unwrap();
    let all = [&older, &newer, &other, &same[0], &same[1]].map(Clone::clone);
    let expected = BTreeSet::from([newer.id(), other.id(), first]);
    for turned in 0..all.len() {
        let mut order = all.to_vec();
        order.rotate_left(turned);
        let (mut one_by_one, mut together) = (book(), book());
        for signed in order.clone() {
            one_by_one.hear_of(vec![signed]);
        }
        together.hear_of(order);
        assert_eq!(one_by_one.held_of(&all), expected);
        assert_eq!(together.held_of(&all), expected);
    }

    // One too long to keep takes the place of none.
    let long = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(200)?;
        out.u8(2)?.map(2)?.u8(1)?.bytes(&[1])?;
        out.u8(2)?.array(2)?.u8(1)?.u64(9)?;
        out.u8(3)?.bytes(signer.node_id().as_bytes())?;
        out.u8(4)?.bytes(&[0; MAX_LIMITED_LEN]).map(drop)
    });
    let long = signed_body(&signer, &long);
    let mut kept = book();
    kept.hear_of(vec![newer.clone()]);
    kept.hear_of(vec![long.clone()]);
    assert!(kept.holds(newer.id()) && !kept.holds(long.id()));

    // Which are kept stays the same as later ones take their place.
    let [ones, twos] = [1, 2].map(|number| -> Vec<_> {
        let about = 0..MAX_UNKNOWN as u8 + 20;
        about
            .map(|about| renewed(&identity(50), about, number, 0))
            .collect()
    });
    let mut book = book();
    book.hear_of(ones.clone());
    let held = |book: &Kept, all: &[Signed]| -> Vec<bool> {
        all.iter().map(|signed| book.holds(signed.id())).collect()
    };
    let first = held(&book, &ones);
    assert_eq!(first.iter().filter(|held| **held).count(), MAX_UNKNOWN);
    book.hear_of(twos.clone());
    assert_eq!(held(&book, &twos), first);
    assert!(!held(&book, &ones).contains(&true));
}

/// That a signer has admitted one that it has since removed doesn't make that one's
/// admission of it count, apart from in working out what to keep.
// spec: MWIR#kept-membership-statements
#[test]
fn a_host_that_a_removed_device_calls_a_device_keeps_all_that_it_has_said() {
    let mut saved = Saved::default();
    saved.apply(&Change::Identities(vec![id(100)]));
    let book = opened(&saved).unwrap();
    let mut book = Kept { saved, book };

    let own = identity(100);
    let removal = Membership {
        removes: vec![Removal {
            reason: Some(Reason::Revoked),
            ..Removal::new(id(60), NodeType::DEVICE_SIGNER)
        }],
        ..Membership::default()
    };
    let mut all: Vec<_> = (0..68).map(|node| admission_by(&own, node)).collect();
    all.push(admission(100, 60, NodeType::DEVICE_SIGNER));
    all.push(Signed::by(&own, Content::Membership(removal)));
    book.hear_of(all.clone());
    book.hear_of(vec![admission(60, 100, NodeType::DEVICE_MEMBER)]);
    assert_eq!(book.held_of(&all).len(), 70);
    assert_eq!(
        book.standing(id(100)),
        Standing::Trusted(NodeType::HOST_SIGNER)
    );
}

// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
#[test]
fn what_any_identity_of_a_node_has_signed_is_under_no_limit() {
    let mut saved = saved(2);
    saved.apply(&Change::Identities(vec![id(100), id(101)]));
    let book = opened(&saved).unwrap();
    let mut book = Kept { saved, book };

    let made_up = (0..2_000_u16).map(|node| {
        let mut of = [8; 32];
        of[..2].copy_from_slice(&node.to_be_bytes());
        NodeId::from_bytes(of)
    });
    let other = identity(101);
    let long = admission_of_all(&other, made_up);
    assert!(long.statement.len() > MAX_LIMITED_LEN);
    let mut all = vec![long, unknown(&other, 0, MAX_LIMITED_LEN)];
    all.extend((0..MAX_UNKNOWN_EACH as u32 + 1).map(|number| unknown(&other, number, 0)));
    all.extend((0..MAX_UNVOUCHED as u32 + 1).map(|node| admission_by(&other, node)));
    book.hear_of(all.clone());
    assert_eq!(book.held_of(&all).len(), all.len());
}

// spec: MWIR#kept-membership-statements
#[test]
fn only_so_many_nodes_can_be_named_at_once_by_what_an_unread_node_leads_to() {
    let (unread, led_to, stranger) = (identity(70), identity(71), identity(50));
    let trusting = || {
        let mut book = book_with_unread(&[70]);
        book.hear_of(vec![admission_of_all(&unread, [led_to.node_id()])]);
        book
    };
    let made_up =
        |from: u8, count: u8| (from..from + count).map(|byte| NodeId::from_bytes([byte; 32]));
    let naming = |signer: &IdentityKey, admitted: u8, removed: u8| {
        let removes = made_up(100, removed);
        let said = Membership {
            admits: made_up(0, admitted)
                .map(|node| Admission::new(node, NodeType::DEVICE_MEMBER))
                .collect(),
            removes: removes
                .map(|node| Removal::new(node, NodeType::DEVICE_MEMBER))
                .collect(),
            ..Membership::default()
        };
        Signed::by(signer, Content::Membership(said))
    };
    // None of these can be read, and a later version may make more of them.
    let unreadable = |signer: &IdentityKey, count: u8| {
        let body = cbor::encode(|out| {
            out.map(4)?.u8(1)?.u8(4)?;
            out.u8(3)?.bytes(signer.node_id().as_bytes())?;
            out.u8(4)?.array(u64::from(count))?;
            for _ in 0..count {
                out.u8(0)?;
            }
            out.u8(5)?.array(0).map(drop)
        });
        signed_body(signer, &body)
    };
    for signer in [&unread, &led_to] {
        let most = MAX_NAMED as u8;
        let kept = [naming(signer, most - 20, 20), unreadable(signer, most)];
        let over = [naming(signer, most - 20, 21), unreadable(signer, most + 1)];
        let all = [kept.clone(), over].concat();
        let book = Kept::hear_together_or_not(&all, trusting);
        assert_eq!(book.held_of(&all), kept.iter().map(Signed::id).collect());
    }
    for signer in [identity(1), stranger] {
        let all = [naming(&signer, 65, 65), unreadable(&signer, 65)];
        let book = Kept::hear_together_or_not(&all, trusting);
        assert_eq!(book.held_of(&all).len(), all.len());
    }

    // One that isn't kept leads to nobody.
    let others = made_up(0, MAX_NAMED as u8).chain([id(72)]);
    let over = admission_of_all(&unread, others);
    let said = naming(&identity(72), 65, 0);
    let all = [over.clone(), said.clone()];
    let book = Kept::hear_together_or_not(&all, trusting);
    assert_eq!(book.held_of(&all), BTreeSet::from([said.id()]));
}

/// However much is sent, by a node that could go on sending it for ever.
// spec: MWIR#signed-statements
// spec: MWIR#kept-membership-statements
#[test]
fn nothing_is_made_of_what_is_not_to_be_kept_and_little_of_what_cannot_count() {
    let unread = identity(70);
    let mut book = book_with_unread(&[70]);
    let naming = |signer: &IdentityKey, batch: u8, count: u8| -> Vec<_> {
        let said = (0..100).map(|number| Membership {
            admits: (1..count)
                .map(|byte| {
                    let mut of = [byte; 32];
                    of[..2].copy_from_slice(&[batch, number]);
                    Admission::new(NodeId::from_bytes(of), NodeType::DEVICE_MEMBER)
                })
                .collect(),
            removes: vec![Removal::new(id(90), NodeType::DEVICE_MEMBER)],
            ..Membership::default()
        });
        said.map(|said| Signed::by(signer, Content::Membership(said)))
            .collect()
    };
    let mut hear = |heard: &[Signed]| {
        WORKED_OUT.set(0);
        book.hear_of(heard.to_vec());
        (book.held_of(heard).len(), WORKED_OUT.get())
    };
    let over = naming(&unread, 0, MAX_NAMED as u8 + 1);
    for to_find_who_is_under_which_limit in [1, 0] {
        let (held, worked_out) = hear(&over);
        assert_eq!(held, 0);
        assert_eq!(worked_out, to_find_who_is_under_which_limit);
    }
    for (batch, signer) in [(1, &unread), (2, &identity(50))] {
        let most = naming(signer, batch, MAX_NAMED as u8);
        let (held, worked_out) = hear(&most);
        assert_eq!(held, most.len());
        assert!(worked_out <= 2);
    }
}

/// Nobody is trusted or not by them, however many come.
// spec: MWIR#unknown-kinds
#[test]
fn what_is_of_an_unknown_kind_has_nothing_of_trust_worked_out_again() {
    let (signer, later) = (identity(1), identity(60));
    let mut book = book();
    let some = |signer: &IdentityKey, from: u32| -> Vec<_> {
        let numbers = from..from + MAX_UNKNOWN as u32 + 10;
        numbers.map(|number| unknown(signer, number, 0)).collect()
    };
    let hear = |book: &mut Kept, heard: &[Signed]| {
        WORKED_OUT.set(0);
        book.hear_of(heard.to_vec());
        (book.held_of(heard).len(), WORKED_OUT.get())
    };
    assert_eq!(hear(&mut book, &some(&signer, 0)), (74, 1));
    assert_eq!(hear(&mut book, &some(&signer, 100)), (74, 0));
    assert_eq!(hear(&mut book, &some(&later, 0)), (MAX_UNKNOWN, 0));
    // Who is vouched for is found again once it can have changed.
    book.hear_of(vec![admission(1, 60, NodeType::DEVICE_SIGNER)]);
    assert_eq!(hear(&mut book, &some(&later, 100)), (74, 1));
    assert_eq!(hear(&mut book, &some(&later, 200)), (74, 0));
}

// spec: MWIR#signed-statements
// spec: MWIR#kept-membership-statements
#[test]
fn it_changes_nothing_to_hear_only_of_what_is_not_to_be_kept() {
    let unread = identity(70);
    let mut book = book_with_unread(&[70]);
    let over = admission_of_all(&unread, (0..MAX_NAMED as u8 + 1).map(id));
    let proposal = book.hearing(vec![over.clone()]);
    assert!(proposal.is_nothing());

    // That it leaves out one of them leaves the rest to be heard.
    let kept = admission_by(&unread, 0);
    let proposal = book.hearing(vec![over.clone(), kept.clone()]);
    assert!(book.take(proposal));
    assert!(book.holds(kept.id()) && !book.holds(over.id()));
}

// spec: MWIR#membership-statements
// spec: MWIR#kept-membership-statements
// spec: MTRU#taking-over
#[test]
fn what_a_host_signs_in_taking_over_is_kept_where_the_host_is_unread() {
    let (own, phone) = (identity(70), identity(60));
    let mut saved = Saved::default();
    saved.apply(&Change::Identities(vec![own.node_id()]));
    let book = opened(&saved).unwrap();
    let mut book = Kept { saved, book };
    let mut hear = |heard| {
        let judging = Judging {
            changes: book.new_among(heard),
            ..Judging::default()
        };
        let proposal = book.judge(&own, judging);
        let changes = proposal.changes().to_vec();
        book.take(proposal);
        changes
    };

    let made_up = |kind: u8, number: u16| {
        let mut of = [kind; 32];
        of[..2].copy_from_slice(&number.to_be_bytes());
        NodeId::from_bytes(of)
    };
    let removes = |removes| Membership {
        removes,
        ..Membership::default()
    };
    // What a later version says of each can be long.
    let removed = (0..130).map(|number| Removal {
        unknown: UnknownFields::made(&[4], &[&[0x59, 3, 232][..], &[7; 1_000]].concat()),
        ..Removal::new(made_up(9, number), NodeType::DEVICE_MEMBER)
    });
    let retired = Removal {
        reason: Some(Reason::Retired),
        ..Removal::new(phone.node_id(), NodeType::DEVICE_SIGNER)
    };
    hear(vec![
        admission(70, 1, NodeType::HOST_SIGNER),
        admission(1, 60, NodeType::DEVICE_SIGNER),
        admission_of_all(&phone, (0..300).map(|number| made_up(8, number))),
        Signed::by(&phone, Content::Membership(removes(removed.collect()))),
    ]);
    let changes = hear(vec![Signed::by(
        &identity(1),
        Content::Membership(removes(vec![retired])),
    )]);
    let signed: Vec<_> = changes
        .into_iter()
        .filter_map(|change| match change {
            Change::Statement(signed) => Some(signed),
            _ => None,
        })
        .filter(|signed| signed.statement.signer() == own.node_id())
        .collect();
    let named: usize = signed.iter().map(|signed| signed.statement.named()).sum();
    assert_eq!(named, 430);

    let mut other = book_with_unread(&[70]);
    other.hear_of(signed.clone());
    assert_eq!(other.held_of(&signed).len(), signed.len());
}

/// Each part comes to be held, and a stolen phone can have made up any number of nodes.
// spec: MTRU#revoking-a-signer
#[test]
fn a_revocation_in_many_parts_has_trust_worked_out_no_more_than_one_in_few() {
    let (phone, other) = (identity(70), identity(1));
    let revoke = |parts: usize| {
        let mut books = [(100, 1), (1, 100)].map(|(own, other)| {
            let mut saved = Saved::default();
            saved.apply(&Change::Identities(vec![id(own)]));
            let admission = admission(own, other, NodeType::HOST_SIGNER);
            saved.apply(&Change::Statement(admission));
            let book = opened(&saved).unwrap();
            Kept { saved, book }
        });
        let made_up = (0..parts as u32).map(|part| {
            let nodes = (0..MAX_NAMED as u32).map(|node| {
                let mut of = [9; 32];
                of[..8].copy_from_slice(&[part.to_be_bytes(), node.to_be_bytes()].concat());
                NodeId::from_bytes(of)
            });
            admission_of_all(&phone, nodes)
        });
        let admitted = admission(100, 70, NodeType::DEVICE_SIGNER);
        let phones: Vec<_> = [admitted].into_iter().chain(made_up).collect();
        let [by, at] = &mut books;
        by.hear_of(phones.clone());
        let hear = |at: &mut Kept, heard| {
            let judging = Judging {
                changes: at.new_among(heard),
                ..Judging::default()
            };
            WORKED_OUT.set(0);
            let proposal = at.judge(&other, judging);
            let worked_out = WORKED_OUT.get();
            at.take(proposal);
            worked_out
        };
        hear(at, phones);

        let choices = Choices {
            reason: Some(Reason::Revoked),
            ..Choices::default()
        };
        let says = by.position().plan(id(70), &choices).unwrap().said;
        assert!(says.len() >= parts);
        let judging = Judging {
            says,
            ..Judging::default()
        };
        WORKED_OUT.set(0);
        let proposal = by.judge(&identity(100), judging);
        let by_signer = WORKED_OUT.get();
        let said = proposal.changes().iter().filter_map(|change| match change {
            Change::Statement(signed) => Some(signed.clone()),
            _ => None,
        });
        let said: Vec<_> = said.collect();
        by.take(proposal);
        let by_hearer = hear(at, said);
        for book in [by, at] {
            assert_eq!(book.others().count(), 1);
        }
        (by_signer, by_hearer)
    };
    assert_eq!(revoke(8), revoke(2));
}
