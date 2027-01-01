//! How many statements a node keeps to go by or pass on, and which.
//!
//! Which those are depends on what they say and not on when they came, so that
//! nodes given the same ones keep the same ones.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map},
    sync::Arc,
};

use crate::{
    id::{NodeId, StatementId},
    statement::{Content, Facts, Line, Membership},
    trust::{NodeType, View},
};

/// How many statements of unknown kinds to keep from all other signers together.
// spec: MWIR#unknown-kinds
pub(super) const MAX_UNKNOWN: usize = 64;

/// How many statements of unknown kinds to keep from each signer that would be
/// trusted, or that one of those admits as unread, if nothing were removed. It is
/// also how many to keep from all the nodes that only such an unread one leads to.
// spec: MWIR#unknown-kinds
pub(super) const MAX_UNKNOWN_EACH: usize = 1_024;

/// How many membership statements to keep from signers that would not be trusted
/// even if nothing were removed.
// spec: MWIR#kept-membership-statements
pub(super) const MAX_UNVOUCHED: usize = 1_024;

/// How many membership statements to keep from each node that a signer admits as
/// unread if nothing were removed, and how many from all the nodes that only it
/// leads to.
// spec: MWIR#kept-membership-statements
pub(super) const MAX_BY_UNREAD: usize = 1_024;

/// How many membership statements to keep from each device member.
// spec: MWIR#kept-membership-statements
pub(super) const MAX_BY_MEMBER: usize = 64;

/// The longest statement to keep that any of these limits counts.
// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
pub(super) const MAX_LIMITED_LEN: usize = 65_536;

/// The most nodes that a membership statement can admit and remove in all, to be
/// kept under the limits for an unread node and for those it leads to.
// spec: MWIR#kept-membership-statements
pub(super) const MAX_NAMED: usize = 64;

/// Which of these statements are more than a node keeps. `vouched` gives what the
/// node makes of them [if nothing is removed](crate::trust::Statements::vouched_for),
/// and `own` are its identities, none of whose statements is ever one of these but
/// for a later one.
// spec: MWIR#signed-statements
pub(super) fn over_limits<'a>(
    held: impl IntoIterator<Item = &'a Arc<Facts>>,
    vouched: impl FnOnce() -> View,
    own: &[NodeId],
) -> BTreeSet<StatementId> {
    let mut over = BTreeSet::new();
    let mut by = by_signer(held, own, &mut over);
    // What it makes of its own type can change with what others say.
    // spec: MWIR#kept-membership-statements
    // spec: MWIR#unknown-kinds
    by.retain(|signer, _| !own.contains(signer));
    // Whom a node would trust takes work to find, and is no use to know while
    // none of the limits could have been reached.
    if !may_be_over(&by) {
        return over;
    }
    let Signers {
        mut trusted,
        mut members,
        mut unread,
        mut others,
    } = Signers::sort(by, &vouched());

    // spec: MWIR#kept-membership-statements
    let limited = members.iter_mut().chain(&mut unread);
    for said in limited.chain(others.values_mut()) {
        said.let_go_of(is_long, &mut over);
    }
    for said in &mut unread {
        said.let_go_of(names_many, &mut over);
    }
    // spec: MWIR#unknown-kinds
    let each = trusted.iter_mut().chain(&mut members).chain(&mut unread);
    for said in each {
        let unknown = &mut said.unknown;
        keep_first(MAX_UNKNOWN_EACH, unknown, place_of_unknown, &mut over);
    }
    // spec: MWIR#kept-membership-statements
    for (signers, most) in [(&mut members, MAX_BY_MEMBER), (&mut unread, MAX_BY_UNREAD)] {
        for said in signers {
            let membership = &mut said.membership;
            keep_first(most, membership, place_of_membership, &mut over);
        }
    }
    keep_led_to(&unread, &mut others, &mut over);

    let mut strangers = Said::default();
    for said in others.into_values() {
        strangers.membership.extend(said.membership);
        strangers.unknown.extend(said.unknown);
    }
    let Said {
        membership,
        unknown,
    } = &mut strangers;
    keep_first(MAX_UNKNOWN, unknown, place_of_unknown, &mut over);
    let by_id = |facts: &Facts| (false, *facts.id().as_bytes());
    keep_first(MAX_UNVOUCHED, membership, by_id, &mut over);
    over
}

/// What one signer has said that there are limits on.
#[derive(Default)]
struct Said<'a> {
    membership: Vec<&'a Facts>,
    unknown: Vec<&'a Facts>,
}

impl Said<'_> {
    fn let_go_of(&mut self, which: fn(&Facts) -> bool, over: &mut BTreeSet<StatementId>) {
        let gone = self.membership.extract_if(.., |facts| which(facts));
        over.extend(gone.map(|facts| facts.id()));
    }
}

/// What each signer has said, by the limits that it is under.
#[derive(Default)]
struct Signers<'a> {
    /// All but [device members](Self::members).
    trusted: Vec<Said<'a>>,
    members: Vec<Said<'a>>,
    /// Those that a signer admits and that would be unread.
    unread: Vec<Said<'a>>,
    others: BTreeMap<NodeId, Said<'a>>,
}

impl<'a> Signers<'a> {
    // spec: MWIR#kept-membership-statements
    fn sort(by: BTreeMap<NodeId, Said<'a>>, vouched: &View) -> Self {
        let mut signers = Self::default();
        for (signer, said) in by {
            match vouched.standing(signer).trusted() {
                Some(NodeType::DEVICE_MEMBER) => signers.members.push(said),
                Some(_) => signers.trusted.push(said),
                None if vouched.is_unread_by_signer(signer) => signers.unread.push(said),
                None => {
                    signers.others.insert(signer, said);
                }
            }
        }
        signers
    }
}

/// What each signer has said, without the statements of unknown kinds that are too
/// long or that a later one takes the place of.
// spec: MWIR#unknown-kinds
fn by_signer<'a>(
    held: impl IntoIterator<Item = &'a Arc<Facts>>,
    own: &[NodeId],
    over: &mut BTreeSet<StatementId>,
) -> BTreeMap<NodeId, Said<'a>> {
    let mut by: BTreeMap<NodeId, Said<'_>> = BTreeMap::new();
    for facts in held {
        match facts.regardless_of_limits() {
            Content::Membership(_) => by.entry(facts.signer()).or_default().membership.push(facts),
            // It takes the place of none that could be kept.
            Content::Unknown(_) if is_long(facts) && !own.contains(&facts.signer()) => {
                over.insert(facts.id());
            }
            Content::Unknown(_) => by.entry(facts.signer()).or_default().unknown.push(facts),
            _ => {}
        }
    }
    for said in by.values_mut() {
        said.unknown = latest_of_each(std::mem::take(&mut said.unknown), over);
    }
    by
}

/// Whether any limit could have been reached, whoever the signers are.
fn may_be_over(by: &BTreeMap<NodeId, Said<'_>>) -> bool {
    let membership = by.values().map(|said| &said.membership);
    let unknown = by.values().map(|said| said.unknown.len());
    membership.clone().map(Vec::len).sum::<usize>() > MAX_UNVOUCHED
        || unknown.sum::<usize>() > MAX_UNKNOWN
        || membership.clone().any(|said| {
            said.len() > MAX_BY_MEMBER
                || said.iter().any(|facts| is_long(facts) || names_many(facts))
        })
}

fn is_long(facts: &Facts) -> bool {
    facts.len() > MAX_LIMITED_LEN
}

fn names_many(facts: &Facts) -> bool {
    facts.named() > MAX_NAMED
}

/// Where a statement comes among others: those with `false` first, and then by
/// these bytes.
type Place = (bool, [u8; 32]);

/// Where a membership statement comes among those by a node that isn't to say
/// much.
// spec: MWIR#kept-membership-statements
fn place_of_membership(facts: &Facts) -> Place {
    let removes = facts
        .membership()
        .into_iter()
        .flat_map(|said| &said.removes);
    let departs = removes
        .map(|removal| removal.node)
        .any(|node| node == facts.signer());
    (!departs, *facts.id().as_bytes())
}

/// Where a statement of an unknown kind comes among others, which stays the same
/// as later ones take its place.
// spec: MWIR#unknown-kinds
fn place_of_unknown(facts: &Facts) -> Place {
    let line = facts.line();
    let value = line.as_ref().map(Line::as_bytes);
    (false, *value.unwrap_or(facts.id().as_bytes()))
}

/// The latest of those that take each other's place, and every one that takes that
/// of no other.
// spec: MWIR#unknown-kinds
fn latest_of_each<'a>(
    facts: Vec<&'a Facts>,
    superseded: &mut BTreeSet<StatementId>,
) -> Vec<&'a Facts> {
    let mut latest: BTreeMap<_, &Facts> = BTreeMap::new();
    let mut kept = Vec::new();
    for facts in facts {
        let Some(line) = facts.line() else {
            kept.push(facts);
            continue;
        };
        match latest.entry(line) {
            btree_map::Entry::Vacant(first) => {
                first.insert(facts);
            }
            btree_map::Entry::Occupied(mut held) if facts.rank() > held.get().rank() => {
                superseded.insert(held.insert(facts).id());
            }
            btree_map::Entry::Occupied(_) => {
                superseded.insert(facts.id());
            }
        }
    }
    kept.extend(latest.into_values());
    kept
}

/// Keep the first `most` of these, and add the rest to what is `over` the limits.
fn keep_first(
    most: usize,
    facts: &mut Vec<&Facts>,
    place: fn(&Facts) -> Place,
    over: &mut BTreeSet<StatementId>,
) {
    facts.sort_by_cached_key(|facts| place(facts));
    let rest = facts.drain(most.min(facts.len())..);
    over.extend(rest.map(|facts| facts.id()));
}

/// Keep what is within the limits shared by the nodes that each of the `unread`
/// ones leads to, and take those nodes from the `others`.
// spec: MWIR#kept-membership-statements
fn keep_led_to(
    unread: &[Said<'_>],
    others: &mut BTreeMap<NodeId, Said<'_>>,
    over: &mut BTreeSet<StatementId>,
) {
    let (mut led_to, mut chosen) = (BTreeSet::new(), BTreeSet::new());
    for said in unread {
        let (nodes, membership) = led_to_by(&said.membership, others);
        // spec: MWIR#unknown-kinds
        let unknown = nodes.iter().flat_map(|node| &others[node].unknown);
        let mut unknown: Vec<_> = unknown.copied().collect();
        unknown.sort_by_cached_key(|facts| place_of_unknown(facts));
        unknown.truncate(MAX_UNKNOWN_EACH);
        chosen.extend(membership.iter().chain(&unknown).map(|facts| facts.id()));
        led_to.extend(nodes);
    }
    for said in led_to.iter().filter_map(|node| others.remove(node)) {
        let said = said.membership.iter().chain(&said.unknown);
        let ids = said.map(|facts| facts.id());
        over.extend(ids.filter(|id| !chosen.contains(id)));
    }
}

/// The nodes that an unread one leads to by what it has `said`, out of `others`,
/// which are those that no signer admits and that have said something. With them
/// is what to keep of their membership statements.
///
/// Each statement is chosen only once its signer is known to be one of them by
/// those chosen before it, so that one that is let go of leads to nobody.
// spec: MWIR#kept-membership-statements
fn led_to_by<'a>(
    said: &[&'a Facts],
    others: &BTreeMap<NodeId, Said<'a>>,
) -> (BTreeSet<NodeId>, Vec<&'a Facts>) {
    let (mut nodes, mut chosen) = (BTreeSet::new(), Vec::new());
    let mut next = BTreeMap::new();
    let mut follow = |facts: &Facts, next: &mut BTreeMap<_, _>| {
        let admitted = facts.membership().into_iter();
        for (node, _) in admitted.flat_map(Membership::all_admitted) {
            if let Some(said) = others.get(&node)
                && nodes.insert(node)
            {
                let said = said.membership.iter().filter(|facts| !names_many(facts));
                next.extend(said.map(|facts| (place_of_membership(facts), *facts)));
            }
        }
    };
    for facts in said {
        follow(facts, &mut next);
    }
    while chosen.len() < MAX_BY_UNREAD
        && let Some((_, first)) = next.pop_first()
    {
        chosen.push(first);
        follow(first, &mut next);
    }
    (nodes, chosen)
}
