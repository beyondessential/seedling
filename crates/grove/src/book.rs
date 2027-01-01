//! What a node knows, and what it would change in that. Saving the changes is
//! left to the node.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, btree_map},
    net::SocketAddr,
    ops::{Bound, Deref},
    sync::Arc,
    time::{Duration, SystemTime},
};

use rand::RngExt;
use snafu::{OptionExt, Snafu};
use tokio::time::Instant;
use tracing::warn;

use crate::{
    address::MAX_LEARNED,
    id::{InviteId, NodeId, StatementId},
    key::IdentityKey,
    secret::{SecretId, StealthSecret},
    state::{
        Asker, Change, Contact, Happening, Heard, HeldAnnouncement, HeldSecret, Invite, Kept,
        LearnedAddress, Older, ReachedAddress, RunningTime, Saved, StateError,
    },
    statement::{
        Announcement, Content, Facts, LatestSecret, Line, Membership, Reason, Removal, Signed,
    },
    trust::{NodeType, Position, Removed, Standing, Statements, UNSIGNED, View},
};

/// Which connection something came by.
///
/// Each is of one connection and never another, unlike `noq`'s own ID for one.
pub(crate) type ConnectionNumber = u64;

/// How many statements of a stealth secret that a node cannot act on it keeps
/// to pass on.
// spec: MWIR#stealth-secret-statements
const MAX_LIMITED_SECRETS: usize = 16;

/// How many statements of unknown kinds to keep from all other signers together.
// spec: MWIR#unknown-kinds
const MAX_UNKNOWN: usize = 64;

/// How many statements of unknown kinds to keep from each signer that would be
/// trusted, or that one of those admits as unread, if nothing were removed. It is
/// also how many to keep from all the nodes that only such an unread one leads to.
// spec: MWIR#unknown-kinds
const MAX_UNKNOWN_EACH: usize = 1_024;

/// How many secret endings to keep once this node holds nothing they name, for
/// those that still do.
// spec: MWIR#secret-endings
const MAX_ENDINGS: usize = 256;

/// How many membership statements to keep from signers that would not be trusted
/// even if nothing were removed.
// spec: MWIR#kept-membership-statements
const MAX_UNVOUCHED: usize = 1024;

/// How many membership statements to keep from each node that a signer admits as
/// unread if nothing were removed, and how many from all the nodes that only it
/// leads to.
// spec: MWIR#kept-membership-statements
const MAX_BY_UNREAD: usize = 1_024;

/// How many membership statements to keep from each device member.
// spec: MWIR#kept-membership-statements
const MAX_BY_MEMBER: usize = 64;

/// The longest statement to keep that any of these limits counts.
// spec: MWIR#kept-membership-statements
// spec: MWIR#unknown-kinds
const MAX_LIMITED_LEN: usize = 65_536;

/// How long a node goes unheard before it is dormant.
// spec: MTRU#dormant-node
const DORMANT_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);

// spec: MCON#learned-addresses
const LEARNED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Snafu)]
#[snafu(display("a counter has reached the highest number there is"))]
pub struct CounterSpent;

/// Changes to a book, and what it comes to with them. They are to be saved
/// before the book [takes them up](Book::take_up).
#[derive(Debug, Default)]
#[must_use = "it changes nothing until it is saved and taken up"]
pub(crate) struct Proposal {
    changes: Vec<Change>,
    from: Option<ConnectionNumber>,
    judged: Option<(Statements, View)>,
    /// The endings among what is dropped that have just been acted on, which are
    /// still to be passed on.
    // spec: MWIR#secret-endings
    acted_on: Vec<StatementId>,
    leaves: bool,
}

impl Proposal {
    fn new(changes: Vec<Change>, from: Option<ConnectionNumber>) -> Self {
        Self {
            changes,
            from,
            ..Self::default()
        }
    }

    pub(crate) fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// Whether there is nothing to it.
    pub(crate) fn is_nothing(&self) -> bool {
        self.changes.is_empty() && self.judged.is_none()
    }
}

/// A statement to pass on, most of which is only in storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToPass {
    facts: Arc<Facts>,
    /// The whole of it, where that is held.
    pub(crate) whole: Option<Signed>,
}

impl Deref for ToPass {
    type Target = Facts;

    fn deref(&self) -> &Facts {
        &self.facts
    }
}

impl From<&Arc<Facts>> for ToPass {
    fn from(facts: &Arc<Facts>) -> Self {
        let facts = facts.clone();
        Self { facts, whole: None }
    }
}

/// One whose statement is held in memory, as those of stealth secrets are.
impl From<&Signed> for ToPass {
    fn from(signed: &Signed) -> Self {
        Self {
            facts: signed.statement.facts().clone(),
            whole: Some(signed.clone()),
        }
    }
}

#[derive(Clone, Debug)]
struct Passing {
    statement: ToPass,
    from: Option<ConnectionNumber>,
    /// Whether it is kept as well.
    is_kept: bool,
}

/// Which of the two sets that are compared apart a statement is in, for one
/// connection.
// spec: MWIR#held-statements
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Set {
    Main = 0,
    /// What a device that is neither end, and is not what it is about, need not
    /// hold.
    Member = 1,
}

impl Set {
    pub(crate) fn of(statement: &Facts, ends: [NodeId; 2]) -> Self {
        let concerns = statement.concerns();
        match !concerns.is_empty() && !concerns.iter().any(|node| ends.contains(node)) {
            true => Self::Member,
            false => Self::Main,
        }
    }
}

pub(crate) struct Book {
    saved: Saved<Arc<Facts>>,
    statements: Statements,
    view: View,
    dormant: BTreeSet<NodeId>,
    /// What is passed on to other nodes, by when it was first held here.
    passing: BTreeMap<u64, Passing>,
    numbers: HashMap<StatementId, u64>,
    revision: u64,
    /// By how long the node had been running when this was opened.
    ran_before: RunningTime,
    opened: Instant,
    /// Whether the node has left the mesh this is of, or can't act in it any
    /// longer. Nothing is saved from then on, since what is saved is of another
    /// mesh, or is for another process to go by.
    left: bool,
}

/// What a new mesh of one begins with.
// spec: MJN#meshes-of-one
pub(crate) fn mesh_of_one(node: NodeId) -> Vec<Change> {
    vec![
        Change::Cleared,
        Change::Identities(vec![node]),
        Change::Secret(HeldSecret {
            number: 0,
            secret: StealthSecret::generate(),
            signed: None,
        }),
    ]
}

/// What it begins with where the node leaves another mesh for it, in which it was
/// `previous`.
pub(crate) fn mesh_after(previous: Option<NodeId>, node: NodeId, asked_by: &Asker) -> Vec<Change> {
    let left = Happening::Left { node, previous };
    let mut changes = mesh_of_one(node);
    changes.push(Change::happened(left, asked_by));
    changes
}

impl Book {
    pub(crate) fn open(saved: Saved<Arc<Facts>>) -> Result<Self, StateError> {
        let mut book = Self {
            statements: Statements::default(),
            view: View::default(),
            dormant: BTreeSet::new(),
            passing: BTreeMap::new(),
            numbers: HashMap::new(),
            revision: 1,
            ran_before: saved.ran,
            opened: Instant::now(),
            left: false,
            saved: Saved::default(),
        };
        book.hold(saved)?;
        Ok(book)
    }

    /// Hold all of this in place of what is held, with whatever is held already
    /// keeping its place among what is passed on.
    fn hold(&mut self, mut saved: Saved<Arc<Facts>>) -> Result<(), StateError> {
        if saved.identities.is_empty() {
            return Err(StateError::load("no mesh has been begun"));
        }
        for seen in saved.seen.values() {
            let content = seen.regardless_of_limits();
            if !matches!(content, Content::MeshKey(_) | Content::UnreadMeshKey(_)) {
                return Err(StateError::load("not a mesh key statement"));
            }
        }
        // Another version can have known the algorithm of its signer's key. The
        // signer's next takes its place.
        // spec: MWIR#unknown-kinds
        saved.announcements.retain(|node, held| {
            let is_unread = matches!(held.newest.regardless_of_limits(), Content::Unknown(_))
                && !saved.identities.contains(node);
            if is_unread {
                let statement = held.newest.id();
                warn!(%node, %statement, "passing over a kept announcement that this version can't read");
            }
            !is_unread
        });
        if saved
            .announcements
            .values()
            .any(|held| held.number().is_none())
        {
            return Err(StateError::load("not an announcement"));
        }

        self.run_from(saved.ran);
        self.saved = saved;
        let mut statements: Vec<_> = self.saved.statements.values().cloned().collect();
        statements.sort_by_key(|(number, _)| *number);
        self.statements = Statements::default();
        for (_, facts) in &statements {
            if let Some(said) = facts.membership() {
                self.statements
                    .insert(facts.id(), facts.signer(), said.clone());
            }
        }
        let secrets = self.saved.secrets.iter();
        let whole = secrets
            .filter_map(|held| held.signed.as_ref())
            .chain(&self.saved.limited_secrets);
        let announcements = self.saved.announcements.values();
        let passing: Vec<_> = statements
            .iter()
            .map(|(_, facts)| ToPass::from(facts))
            .chain(whole.map(ToPass::from))
            .chain(announcements.map(|held| ToPass::from(&held.newest)))
            .collect();
        let kept: BTreeSet<_> = passing.iter().map(|statement| statement.id()).collect();
        let gone: Vec<_> = self.numbers.keys().copied().collect();
        for id in gone.into_iter().filter(|id| !kept.contains(id)) {
            self.stop_passing(id);
        }
        for statement in passing {
            self.pass_on(statement, None);
        }
        self.look_at_all();
        Ok(())
    }

    /// Work out again what everything held comes to.
    fn look_at_all(&mut self) {
        self.see_as(self.statements.seen_by(self.primary()));
        self.look_for_dormant();
    }

    /// Goes up with each statement that comes to be passed on, and each secret
    /// that is retired.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// The identity that this node judges and signs as.
    // spec: MIDN#several-identities
    pub(crate) fn primary(&self) -> NodeId {
        self.saved.identities[0]
    }

    /// Take up what has been saved.
    // spec: MPRC#mesh-directory-contents
    pub(crate) fn take_up(&mut self, proposal: Proposal) {
        let Proposal {
            changes,
            from,
            judged,
            acted_on,
            leaves,
        } = proposal;
        if leaves {
            // What is saved is of another mesh now.
            self.left = true;
            return;
        }
        for change in &changes {
            match change {
                Change::Dropped(id) if acted_on.contains(id) => {
                    self.saved.apply(change);
                    let number = self.numbers.get(id);
                    if let Some(passing) = number.and_then(|number| self.passing.get_mut(number)) {
                        passing.is_kept = false;
                    }
                }
                _ => self.apply(change, from),
            }
        }
        if let Some((statements, view)) = judged {
            self.statements = statements;
            self.see_as(view);
        }
    }

    /// Go by another view, and pass on what it has to be passed on and the one
    /// before did not.
    fn see_as(&mut self, view: View) {
        let held_back: Vec<_> = self
            .passing
            .values()
            .map(|passing| passing.statement.id())
            .filter(|id| !self.is_passed_on(&self.passing[&self.numbers[id]].statement))
            .collect();
        self.view = view;
        for id in held_back {
            let number = self.numbers[&id];
            if self.is_passed_on(&self.passing[&number].statement)
                && let Some(passing) = self.passing.remove(&number)
            {
                self.revision += 1;
                self.numbers.insert(id, self.revision);
                self.passing.insert(self.revision, passing);
            }
        }
    }

    /// Whether others are to have a statement that is held here.
    // spec: MWIR#held-statements
    fn is_passed_on(&self, statement: &Facts) -> bool {
        let signer = statement.signer();
        match statement.regardless_of_limits() {
            Content::Announcement(_) | Content::UnreadAnnouncement(_) => {
                self.is_own(signer) || self.is_trusted_or_unread(signer)
            }
            Content::SecretEnding(_) => {
                self.is_own(signer)
                    || self.standing(signer) == Standing::Trusted(NodeType::HOST_SIGNER)
            }
            _ => true,
        }
    }

    /// Take up what another process of this node has saved. Whatever that led to
    /// has been reported by the other.
    // spec: MIDN#counters
    pub(crate) fn catch_up(&mut self, changes: &[Change]) {
        for change in changes {
            match change {
                Change::Cleared => {
                    self.left = true;
                    return;
                }
                Change::Ran(ran) => self.run_from(*ran),
                Change::Statement(signed) => {
                    if let Some(said) = signed.statement.membership() {
                        let (id, signer) = (signed.id(), signed.statement.signer());
                        self.statements.insert(id, signer, said.clone());
                    }
                }
                Change::Dropped(id) => self.statements.remove(*id),
                _ => {}
            }
            self.apply(change, None);
        }
        self.look_at_all();
    }

    /// Take up everything there is by now, where what is new can't be told from
    /// the rest.
    pub(crate) fn catch_up_with(&mut self, saved: Saved<Arc<Facts>>) -> Result<(), StateError> {
        // A node that leaves its mesh takes a new identity, and never has any
        // that it had before.
        if !saved.identities.is_empty() && !saved.identities.iter().any(|node| self.is_own(*node)) {
            self.left = true;
            return Ok(());
        }
        self.hold(saved)?;
        // There may be fewer secrets, which nothing else would say.
        self.revision += 1;
        Ok(())
    }

    /// Save nothing from here on.
    pub(crate) fn abandon(&mut self) {
        self.left = true;
    }

    /// Go into a new mesh of one as `begun`. Nothing can be saved of this book
    /// any longer.
    // spec: MJN#leaving
    pub(crate) fn leave(&self, begun: NodeId, asked_by: &Asker) -> Proposal {
        let mut changes = mesh_after(Some(self.primary()), begun, asked_by);
        changes.extend(self.cancelling(asked_by));
        Proposal {
            leaves: true,
            ..Proposal::new(changes, None)
        }
    }

    /// What cancels every invite there is.
    // spec: MSHM#listing-invites
    pub(crate) fn cancelling(&self, asked_by: &Asker) -> Vec<Change> {
        self.invites()
            .flat_map(|invite| ending(invite.id, Some(asked_by)))
            .collect()
    }

    pub(crate) fn has_left(&self) -> bool {
        self.left
    }

    fn apply(&mut self, change: &Change, from: Option<ConnectionNumber>) {
        match change {
            Change::Secret(held) => {
                if let Some(signed) = &held.signed {
                    self.pass_on(signed.into(), from);
                }
            }
            Change::Retired(id) => {
                let held = self
                    .saved
                    .secrets
                    .iter()
                    .find(|held| held.secret.id() == *id);
                if let Some(signed) = held.and_then(|held| held.signed.clone()) {
                    self.stop_passing(signed.id());
                }
                self.revision += 1;
            }
            Change::LimitedSecrets(kept) => {
                for old in self.saved.limited_secrets.clone() {
                    if !kept.contains(&old) {
                        self.stop_passing(old.id());
                    }
                }
                for signed in kept {
                    self.pass_on(signed.into(), from);
                }
            }
            Change::Announcement { signed, .. } => {
                let node = signed.statement.signer();
                if let Some(old) = self.saved.announcements.get(&node) {
                    self.stop_passing(old.newest.id());
                }
                self.pass_on(signed.statement.facts().into(), from);
            }
            Change::Statement(signed) => {
                // What this node signs over something a peer has passed on is
                // news to that peer too.
                let own = self.saved.identities.contains(&signed.statement.signer());
                let statement = match signed.statement.regardless_of_limits() {
                    // It may have to be passed on once it is no longer saved.
                    Content::SecretEnding(_) => signed.into(),
                    _ => signed.statement.facts().into(),
                };
                self.pass_on(statement, from.filter(|_| !own));
            }
            Change::Dropped(id) => self.stop_passing(*id),
            Change::Heard { node, .. } => {
                self.dormant.remove(node);
            }
            Change::Happened { .. } => return,
            Change::Cleared
            | Change::Identities(_)
            | Change::Dismissed(_)
            | Change::Counter { .. }
            | Change::Seen(_)
            | Change::Ran(_)
            | Change::Contact { .. }
            | Change::Invite(_)
            | Change::InviteEnded(_)
            | Change::Learned(_) => {}
        }
        self.saved.apply(change);
    }

    fn pass_on(&mut self, statement: ToPass, from: Option<ConnectionNumber>) {
        if self.numbers.contains_key(&statement.id()) {
            return;
        }
        self.revision += 1;
        self.numbers.insert(statement.id(), self.revision);
        let passing = Passing {
            statement,
            from,
            is_kept: true,
        };
        self.passing.insert(self.revision, passing);
    }

    fn stop_passing(&mut self, id: StatementId) {
        if let Some(number) = self.numbers.remove(&id) {
            self.passing.remove(&number);
        }
    }

    /// Every statement first held after `after` and up to `to`, apart from those
    /// that came by a connection. Those that others are judged by come first.
    // spec: MWIR#statement-streams
    pub(crate) fn passing_between(
        &self,
        after: u64,
        to: u64,
        connection: Option<ConnectionNumber>,
    ) -> Vec<ToPass> {
        let mut passing: Vec<_> = self
            .passing
            .range((Bound::Excluded(after), Bound::Included(to)))
            .filter(|(_, passing)| connection.is_none() || passing.from != connection)
            .filter(|(_, passing)| self.is_passed_on(&passing.statement))
            .map(|(_, passing)| passing.statement.clone())
            .collect();
        passing.sort_by_key(|statement| !statement.goes_first());
        passing
    }

    /// The IDs of every statement that is passed on, by the set each is in for a
    /// connection between these two.
    // spec: MWIR#held-statements
    pub(crate) fn held(&self, ends: [NodeId; 2]) -> impl Iterator<Item = (Set, StatementId)> {
        let held = self.passing.values().filter(|passing| passing.is_kept);
        let held = held.map(|passing| &passing.statement);
        held.filter(|statement| self.is_passed_on(statement))
            .map(move |statement| (Set::of(statement, ends), statement.id()))
    }

    pub(crate) fn holds(&self, id: StatementId) -> bool {
        self.numbers.contains_key(&id)
    }
}

/// Mesh keys.
impl Book {
    /// Raise the counter of one of this node's identities, past `overtaken_by`
    /// where a peer has shown it a higher one.
    // spec: MWIR#mesh-key-statements
    // spec: MIDN#counters
    pub(crate) fn raise_counter(
        &self,
        identity: NodeId,
        overtaken_by: Option<u64>,
    ) -> Result<(Proposal, u64), CounterSpent> {
        const LEAP: u64 = 1 << 32;

        let held = self.counter(identity);
        let step = rand::rng().random_range(1..=65_536u64);
        let counter = match overtaken_by {
            Some(higher) => held.max(higher).checked_add(LEAP + step),
            None => held.checked_add(step),
        }
        .context(CounterSpentSnafu)?;
        let raised = vec![Change::Counter { identity, counter }];
        Ok((Proposal::new(raised, None), counter))
    }

    pub(crate) fn counter(&self, identity: NodeId) -> u64 {
        self.saved.counters.get(&identity).copied().unwrap_or(0)
    }

    /// The statement with the highest counter seen from a peer.
    pub(crate) fn highest_seen(&self, peer: NodeId) -> Option<(u64, &Arc<Facts>)> {
        let seen = self.saved.seen.get(&peer)?;
        match seen.regardless_of_limits() {
            Content::MeshKey(said) => Some((said.counter, seen)),
            Content::UnreadMeshKey(counter) => Some((*counter, seen)),
            _ => None,
        }
    }

    // spec: MIDN#counters
    pub(crate) fn note_seen(&self, signed: Signed) -> Proposal {
        Proposal::new(vec![Change::Seen(signed)], None)
    }
}

/// Stealth secrets.
impl Book {
    pub(crate) fn current_secret(&self) -> Option<&HeldSecret> {
        self.saved.secrets.first()
    }

    /// The current secret and then each former one that is still accepted.
    pub(crate) fn secrets(&self) -> &[HeldSecret] {
        &self.saved.secrets
    }

    /// The secrets but the current one.
    pub(crate) fn former(&self) -> impl Iterator<Item = &HeldSecret> {
        self.secrets().iter().skip(1)
    }

    /// Hold a stealth secret, where that changes anything.
    pub(crate) fn hold_secret(
        &self,
        held: HeldSecret,
        from: Option<ConnectionNumber>,
        asked_by: Option<&Asker>,
    ) -> Proposal {
        if self.saved.retired.contains(&held.secret.id()) {
            return Proposal::default();
        }
        let already = self
            .secrets()
            .iter()
            .find(|other| other.secret == held.secret);
        if already.is_some_and(|already| held.signed.is_none() || already.signed.is_some()) {
            return Proposal::default();
        }
        let mut changes = vec![Change::Secret(held)];
        changes.extend(asked_by.map(|asker| Change::happened(Happening::SecretRotated, asker)));
        Proposal::new(changes, from)
    }

    /// Keep a secret's statement only to pass it on.
    // spec: MWIR#unknown-fields
    pub(crate) fn hold_limited_secret(
        &self,
        signed: Signed,
        from: Option<ConnectionNumber>,
    ) -> Proposal {
        if self.holds(signed.id()) {
            return Proposal::default();
        }
        // spec: MWIR#stealth-secret-statements
        let order = |signed: &Signed| {
            let number = match signed.statement.regardless_of_limits() {
                Content::Secret(said) => Some(said.number),
                _ => None,
            };
            (Reverse(number), signed.id())
        };
        let mut kept = self.saved.limited_secrets.clone();
        kept.push(signed);
        kept.sort_by_key(order);
        kept.truncate(MAX_LIMITED_SECRETS);
        if kept == self.saved.limited_secrets {
            return Proposal::default();
        }
        Proposal::new(vec![Change::LimitedSecrets(kept)], from)
    }

    /// Stop accepting former secrets. The current one is never retired.
    // spec: MCON#rotation
    pub(crate) fn retire(&self, listed: &[SecretId]) -> Proposal {
        let former = self.former().map(|held| held.secret.id());
        let retired: Vec<_> = former.filter(|id| listed.contains(id)).collect();
        let held = self.secrets().iter().map(|held| held.secret.id());
        let held: Vec<_> = held.filter(|id| !retired.contains(id)).collect();
        let over = self.endings_over(&held, None);
        let acted_on = self.endings().filter(|(id, named)| {
            over.contains(id) && named.iter().any(|named| retired.contains(named))
        });
        let acted_on = acted_on.map(|(id, _)| id).collect();
        let changes = retired.iter().copied().map(Change::Retired);
        let changes = changes.chain(over.into_iter().map(Change::Dropped));
        Proposal {
            acted_on,
            ..Proposal::new(changes.collect(), None)
        }
    }

    /// Every ending held, whether or not it is acted on.
    fn endings(&self) -> impl Iterator<Item = (StatementId, &Vec<SecretId>)> {
        let statements = self.saved.statements.iter();
        statements.filter_map(|(id, (_, facts))| Some((*id, secrets_ended_by(facts)?)))
    }

    /// The endings to let go of once `held` are the secrets held, with `new` as
    /// one more.
    // spec: MWIR#secret-endings
    fn endings_over(&self, held: &[SecretId], new: Option<&Facts>) -> Vec<StatementId> {
        let new = new.and_then(|facts| Some((facts.id(), secrets_ended_by(facts)?)));
        let mut spent: Vec<_> = self
            .endings()
            .chain(new)
            .filter(|(_, named)| !named.iter().any(|named| held.contains(named)))
            .map(|(id, _)| id)
            .collect();
        spent.sort();
        spent.split_off(spent.len().min(MAX_ENDINGS))
    }

    /// Every secret that a host signer has ended.
    // spec: MCON#rotation
    pub(crate) fn ended(&self) -> Vec<SecretId> {
        let statements = self.saved.statements.values();
        let acted_on = statements.filter(|(_, facts)| facts.understood().is_some());
        acted_on
            .filter_map(|(_, facts)| secrets_ended_by(facts))
            .flatten()
            .copied()
            .collect()
    }

    /// Keep an ending to act on and pass on.
    // spec: MWIR#secret-endings
    pub(crate) fn hold_ending(
        &self,
        signed: Signed,
        from: Option<ConnectionNumber>,
        happened: Option<(usize, &Asker)>,
    ) -> Proposal {
        if self.holds(signed.id()) {
            return Proposal::default();
        }
        let held: Vec<_> = self.secrets().iter().map(|held| held.secret.id()).collect();
        let over = self.endings_over(&held, Some(signed.statement.facts()));
        if over.contains(&signed.id()) {
            return Proposal::default();
        }
        let mut changes = vec![Change::Statement(signed)];
        changes.extend(over.into_iter().map(Change::Dropped));
        changes.extend(happened.map(|(count, asker)| {
            Change::happened(Happening::FormerSecretsEnded { count }, asker)
        }));
        Proposal::new(changes, from)
    }

    pub(crate) fn retired(&self) -> &BTreeSet<SecretId> {
        &self.saved.retired
    }

    /// The former secrets that every node of the mesh but those that are dormant
    /// is known to hold a later one than.
    // spec: MCON#rotation
    pub(crate) fn outdated(&self) -> Vec<SecretId> {
        self.former()
            .filter(|former| {
                self.others_and_unread()
                    .filter(|node| !self.dormant.contains(node))
                    .all(|node| {
                        self.latest_secret_of(node)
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
        self.secrets()
            .iter()
            .any(|held| held.secret.id() == said.id && held.secret < former.secret)
    }

    /// Whether a node is known to hold the current secret.
    pub(crate) fn is_up_to_date(&self, node: NodeId) -> bool {
        let current = self.current_secret().map(HeldSecret::latest);
        current.is_some() && self.latest_secret_of(node) == current
    }

    fn latest_secret_of(&self, node: NodeId) -> Option<LatestSecret> {
        self.announced(node).map(|said| said.latest_secret)
    }
}

/// Announcements, and how each node was last heard from and reached.
impl Book {
    pub(crate) fn ran(&self) -> RunningTime {
        self.ran_before + self.opened.elapsed()
    }

    /// Count from this on, unless the node has been running for longer.
    fn run_from(&mut self, ran: RunningTime) {
        if ran > self.ran() {
            self.ran_before = ran;
            self.opened = Instant::now();
        }
    }

    /// Note how long the node has been running.
    // spec: MTRU#nodes-not-heard-from
    pub(crate) fn note_running(&self) -> Proposal {
        Proposal::new(vec![Change::Ran(self.ran())], None)
    }

    /// The newest announcement by a node that can be acted on.
    pub(crate) fn announced(&self, node: NodeId) -> Option<&Announcement> {
        let held = self.saved.announcements.get(&node)?;
        let latest = held.understood.as_ref().unwrap_or(&held.newest);
        match latest.understood()? {
            Content::Announcement(said) => Some(said),
            _ => None,
        }
    }

    /// Hold announcements, each in place of any earlier one by its signer.
    // spec: MCON#finding-peers
    pub(crate) fn hold_announcements(
        &self,
        heard: Vec<Signed>,
        from: Option<ConnectionNumber>,
    ) -> Proposal {
        let mut held: BTreeMap<NodeId, HeldAnnouncement<Arc<Facts>>> = BTreeMap::new();
        let mut changes = Vec::new();
        for signed in heard {
            let node = signed.statement.signer();
            let before = held
                .get(&node)
                .or_else(|| self.saved.announcements.get(&node));
            let rank = signed.statement.rank();
            if before.is_some_and(|held| rank <= held.newest.rank()) {
                continue;
            }
            let older = Older::beside(&signed.statement, before);
            let after = HeldAnnouncement::after(before.cloned(), Kept::of(&signed), older);
            held.insert(node, after);
            changes.push(Change::Announcement { signed, older });
        }

        // spec: MTRU#nodes-not-heard-from
        let heard = Heard {
            at: self.ran(),
            clock: Some(SystemTime::now()),
        };
        let nodes = held.into_keys();
        changes.extend(nodes.map(|node| Change::Heard { node, heard }));
        Proposal::new(changes, from)
    }

    pub(crate) fn heard(&self, node: NodeId) -> Option<Heard> {
        self.saved.heard.get(&node).copied()
    }

    /// Whether a node that this one trusts, or that is unread, is dormant. Those
    /// found to be so are looked for only now and then, and some can have been
    /// removed since.
    // spec: MTRU#dormant-node
    pub(crate) fn is_dormant(&self, node: NodeId) -> bool {
        self.dormant.contains(&node) && !self.is_own(node) && self.is_trusted_or_unread(node)
    }

    // spec: MTRU#dormant-node
    fn now_dormant(&self) -> BTreeSet<NodeId> {
        let now = self.ran();
        self.others_and_unread()
            .filter(|node| {
                self.heard(*node)
                    .is_some_and(|heard| now.saturating_sub(heard.at) >= DORMANT_AFTER)
            })
            .collect()
    }

    /// Look again at which nodes are dormant.
    pub(crate) fn look_for_dormant(&mut self) {
        self.dormant = self.now_dormant();
    }

    pub(crate) fn contact(&self, node: NodeId) -> Option<&Contact> {
        self.saved.contacts.get(&node)
    }

    /// Remember that a node was reached, and where if that leads back to it.
    // spec: MCON#finding-peers
    pub(crate) fn note_met(&self, node: NodeId, reached: Option<ReachedAddress>) -> Proposal {
        let mut contact = self.contact(node).cloned().unwrap_or_default();
        if let Some(reached) = reached {
            contact = contact.and_at(reached);
        }
        contact.last_connected = Some(SystemTime::now());
        contact.idle = false;
        Proposal::new(vec![Change::Contact { node, contact }], None)
    }

    /// Note that the last connection with a node has closed.
    pub(crate) fn note_apart(&self, node: NodeId, idle: bool) -> Proposal {
        let Some(contact) = self.contact(node) else {
            return Proposal::default();
        };
        let mut contact = contact.clone();
        contact.idle = idle;
        contact.last_connected = Some(SystemTime::now());
        Proposal::new(vec![Change::Contact { node, contact }], None)
    }

    /// Note that nodes were out of reach when there was a use for them.
    pub(crate) fn note_unreached(&self, nodes: impl IntoIterator<Item = NodeId>) -> Proposal {
        let changes = nodes.into_iter().filter_map(|node| {
            let contact = self.contact(node).filter(|contact| contact.idle)?;
            let contact = Contact {
                idle: false,
                ..contact.clone()
            };
            Some(Change::Contact { node, contact })
        });
        Proposal::new(changes.collect(), None)
    }

    /// Every other node known to be a host, whether it is still trusted or not.
    // spec: MCON#finding-peers
    pub(crate) fn known_hosts(&self) -> impl Iterator<Item = NodeId> {
        self.view.known_hosts().filter(|node| !self.is_own(*node))
    }

    // spec: MCON#learned-addresses
    pub(crate) fn learned(&self) -> &[LearnedAddress] {
        &self.saved.learned
    }

    /// Hold the addresses that other nodes see this one at now, along with
    /// those seen lately, and say whether the addresses changed.
    // spec: MCON#learned-addresses
    pub(crate) fn see_at(&self, seen: &[SocketAddr]) -> (Proposal, bool) {
        let (at, clock) = (self.ran(), SystemTime::now());
        let mut learned: Vec<_> = seen
            .iter()
            .map(|address| LearnedAddress {
                address: *address,
                at,
                clock,
            })
            .collect();
        for held in &self.saved.learned {
            let fresh = at.saturating_sub(held.at) < LEARNED_FOR;
            if fresh && !learned.iter().any(|other| other.address == held.address) {
                learned.push(*held);
            }
        }
        learned.truncate(MAX_LEARNED);
        if learned == self.saved.learned {
            return (Proposal::default(), false);
        }
        let addresses = |learned: &[LearnedAddress]| -> BTreeSet<_> {
            learned.iter().map(|held| held.address).collect()
        };
        let changed = addresses(&learned) != addresses(&self.saved.learned);
        (Proposal::new(vec![Change::Learned(learned)], None), changed)
    }
}

/// Invites.
impl Book {
    pub(crate) fn invites(&self) -> impl Iterator<Item = &Invite> {
        self.saved.invites.values()
    }

    pub(crate) fn hold_invite(&self, invite: Invite, issued_by: &Asker) -> Proposal {
        let what = Happening::InviteIssued {
            invite: invite.id,
            node_type: invite.node_type,
            expires_at: invite.expires_at,
        };
        let issued = Change::happened(what, issued_by);
        Proposal::new(vec![Change::Invite(invite), issued], None)
    }

    /// Forget an invite, where there is one.
    pub(crate) fn end_invite(&self, id: InviteId, cancelled: Option<&Asker>) -> Proposal {
        if !self.saved.invites.contains_key(&id) {
            return Proposal::default();
        }
        Proposal::new(ending(id, cancelled), None)
    }
}

/// Where something comes among others, by whether it goes ahead and then by these
/// bytes.
fn first_by(ahead: bool, then: &[u8; 32]) -> [u8; 33] {
    let mut place = [0; 33];
    place[0] = u8::from(!ahead);
    place[1..].copy_from_slice(then);
    place
}

/// Where a membership statement comes among those by a node that isn't to say
/// much.
// spec: MWIR#kept-membership-statements
fn place_of_membership(facts: &Facts) -> [u8; 33] {
    let removes = facts
        .membership()
        .into_iter()
        .flat_map(|said| &said.removes);
    let departs = removes
        .map(|removal| removal.node)
        .any(|node| node == facts.signer());
    first_by(departs, facts.id().as_bytes())
}

/// Where a statement of an unknown kind comes among others, which stays the same
/// as later ones take its place.
// spec: MWIR#unknown-kinds
fn place_of_unknown(facts: &Facts) -> [u8; 33] {
    let line = facts.line();
    let value = line.as_ref().map(Line::as_bytes);
    first_by(false, value.unwrap_or(facts.id().as_bytes()))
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

/// What one signer has said that there are limits on.
#[derive(Default)]
struct Said<'a> {
    membership: Vec<&'a Facts>,
    unknown: Vec<&'a Facts>,
}

/// Keep the first `most` of these, and add the rest to what is `over` the limits.
fn keep_first(
    most: usize,
    facts: &mut Vec<&Facts>,
    rank: fn(&Facts) -> [u8; 33],
    over: &mut BTreeSet<StatementId>,
) {
    facts.sort_by_cached_key(|facts| rank(facts));
    let rest = facts.drain(most.min(facts.len())..);
    over.extend(rest.map(|facts| facts.id()));
}

/// The nodes that an unread one leads to by what it has `said`, out of `others`,
/// which are those that no signer admits and that have said something. With them
/// is what to keep of their membership statements.
///
/// Each statement is chosen only once its signer is known to be one of them by
/// those chosen before it, so that one that is let go of leads to nobody.
// spec: MWIR#kept-membership-statements
fn led_to_by<'a>(
    said: Vec<&'a Facts>,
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
                let said = said.membership.iter();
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

/// The secrets that a statement names, where it ends any.
fn secrets_ended_by(facts: &Facts) -> Option<&Vec<SecretId>> {
    match facts.regardless_of_limits() {
        Content::SecretEnding(said) => Some(&said.secrets),
        _ => None,
    }
}

/// What forgets an invite, which was cancelled where someone asked for it.
fn ending(id: InviteId, cancelled: Option<&Asker>) -> Vec<Change> {
    let told = Happening::InviteCancelled { invite: id };
    let told = cancelled.map(|asker| Change::happened(told, asker));
    [Change::InviteEnded(id)].into_iter().chain(told).collect()
}

/// Trust.
impl Book {
    pub(crate) fn standing(&self, node: NodeId) -> Standing {
        self.view.standing(node)
    }

    /// Every trusted node that isn't this one.
    pub(crate) fn others(&self) -> impl Iterator<Item = (NodeId, NodeType)> {
        self.view
            .trusted()
            .iter()
            .filter(|(node, _)| !self.is_own(**node))
            .map(|(node, node_type)| (*node, *node_type))
    }

    // spec: MTRU#unread-node
    pub(crate) fn is_trusted_or_unread(&self, node: NodeId) -> bool {
        self.standing(node).trusted().is_some() || self.view.unread().contains_key(&node)
    }

    /// Every other trusted node, and every one that would be if this node could
    /// read all that it holds.
    // spec: MTRU#unread-node
    pub(crate) fn others_and_unread(&self) -> impl Iterator<Item = NodeId> {
        let unread = self.view.unread().keys().copied();
        self.others().map(|(node, _)| node).chain(unread)
    }

    pub(crate) fn other_hosts(&self) -> impl Iterator<Item = NodeId> {
        let hosts = self.others().filter(|(_, node_type)| node_type.host);
        hosts.map(|(node, _)| node)
    }

    pub(crate) fn view(&self) -> &View {
        &self.view
    }

    pub(crate) fn statements(&self) -> &Statements {
        &self.statements
    }

    pub(crate) fn identities(&self) -> &[NodeId] {
        &self.saved.identities
    }

    pub(crate) fn is_own(&self, node: NodeId) -> bool {
        self.saved.identities.contains(&node)
    }

    /// Whether an operator has dismissed the removal of a host node.
    pub(crate) fn is_dismissed(&self, node: NodeId) -> bool {
        self.saved.dismissed.contains(&node)
    }

    pub(crate) fn statement(&self, id: StatementId) -> Option<ToPass> {
        self.saved
            .statements
            .get(&id)
            .map(|(_, facts)| facts.into())
    }

    /// The changes that hold each of these which isn't held yet.
    pub(crate) fn new_among(&self, heard: Vec<Signed>) -> Vec<Change> {
        let mut new = BTreeSet::new();
        heard
            .into_iter()
            .filter(|signed| !self.holds(signed.id()) && new.insert(signed.id()))
            .map(Change::Statement)
            .collect()
    }

    /// Changes along with everything that follows from them for whom this node
    /// trusts. `primary` is the identity it is to judge and sign as from
    /// then on.
    pub(crate) fn judge(&self, primary: &IdentityKey, judging: Judging<'_>) -> Proposal {
        let Judging {
            mut changes,
            says,
            from,
            asked_by,
        } = judging;
        let me = primary.node_id();
        let mut statements = self.statements.clone();
        let mut view = match me == self.primary() {
            true => self.view.clone(),
            false => statements.seen_by(me),
        };
        let heard: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                Change::Statement(signed) if !self.holds(signed.id()) => {
                    let said = signed.statement.membership()?.clone();
                    Some((signed.id(), signed.statement.signer(), said))
                }
                _ => None,
            })
            .collect();
        // spec: MWIR#signed-statements
        let mut sign = |said: &Membership| {
            let signed = Signed::by(primary, Content::Membership(said.clone()));
            let id = signed.id();
            changes.push(Change::Statement(signed));
            id
        };
        statements.hear(heard, me, &mut view, &mut sign);
        for said in says.into_iter().filter(|said| !said.is_empty()) {
            let id = sign(&said);
            statements.hear([(id, me, said)], me, &mut view, &mut sign);
        }

        let dropped = self.drop_over_limits(&changes, &mut statements, me);
        if !dropped.is_empty() {
            view = statements.seen_by(me);
        }
        // What is new and not kept is as if it had never come.
        changes.retain(
            |change| !matches!(change, Change::Statement(signed) if dropped.contains(&signed.id())),
        );
        let held = dropped.into_iter().filter(|id| self.holds(*id));
        changes.extend(held.map(Change::Dropped));
        // spec: MTRU#nodes-not-heard-from
        let at = self.ran();
        let first_held: Vec<_> = view
            .known()
            .filter(|node| !self.saved.heard.contains_key(node))
            .map(|node| Change::Heard {
                node,
                heard: Heard { at, clock: None },
            })
            .collect();
        changes.extend(first_held);
        changes.extend(self.followed(&view, me, asked_by));

        Proposal {
            judged: Some((statements, view)),
            ..Proposal::new(changes, from)
        }
    }

    /// Let go of the statements that are more than a node keeps. Which those are
    /// depends on what they say and not on when they came, so that nodes given
    /// the same ones keep the same ones.
    // spec: MWIR#signed-statements
    fn drop_over_limits(
        &self,
        changes: &[Change],
        statements: &mut Statements,
        me: NodeId,
    ) -> BTreeSet<StatementId> {
        let held = self.saved.statements.values().map(|(_, facts)| facts);
        let new = changes.iter().filter_map(|change| match change {
            Change::Statement(signed) => Some(signed.statement.facts()),
            _ => None,
        });
        let mut all: BTreeMap<_, _> = held.chain(new).map(|facts| (facts.id(), facts)).collect();
        all.retain(|_, facts| {
            facts.is_membership() || matches!(facts.regardless_of_limits(), Content::Unknown(_))
        });
        let dropped = self.over_limits(all.into_values(), statements, me);
        for id in &dropped {
            statements.remove(*id);
        }
        dropped
    }

    fn over_limits<'a>(
        &self,
        all: impl Iterator<Item = &'a Arc<Facts>>,
        statements: &Statements,
        me: NodeId,
    ) -> BTreeSet<StatementId> {
        let is_long = |facts: &&Facts| facts.len() > MAX_LIMITED_LEN;
        let mut over = BTreeSet::new();
        let mut by: BTreeMap<NodeId, Said<'_>> = BTreeMap::new();
        for facts in all {
            let said = by.entry(facts.signer()).or_default();
            if facts.is_membership() {
                said.membership.push(facts);
            } else if is_long(&&**facts) {
                // It takes the place of none that could be kept.
                // spec: MWIR#unknown-kinds
                over.insert(facts.id());
            } else {
                said.unknown.push(facts);
            }
        }
        for said in by.values_mut() {
            said.unknown = latest_of_each(std::mem::take(&mut said.unknown), &mut over);
        }
        // Whom this node would trust takes work to find, and is no use to know
        // while none of the limits could have been reached.
        let membership = by.values().map(|said| &said.membership);
        let may_be_over = membership.clone().map(Vec::len).sum::<usize>() > MAX_UNVOUCHED
            || by.values().map(|said| said.unknown.len()).sum::<usize>() > MAX_UNKNOWN
            || membership
                .clone()
                .any(|said| said.len() > MAX_BY_MEMBER || said.iter().any(is_long));
        if !may_be_over {
            return over;
        }

        let vouched = statements.vouched_for(me);
        let (mut admitting, mut others) = (Vec::new(), BTreeMap::new());
        for (signer, mut said) in by {
            let trusted = vouched.standing(signer).trusted();
            let is_known = trusted.is_some() || self.is_own(signer);
            let is_member = trusted == Some(NodeType::DEVICE_MEMBER);
            // spec: MWIR#kept-membership-statements
            if !is_known || is_member {
                let long = said.membership.extract_if(.., |facts| is_long(facts));
                over.extend(long.map(|facts| facts.id()));
            }
            if !is_known && !vouched.is_unread_by_signer(signer) {
                others.insert(signer, said);
                continue;
            }
            // spec: MWIR#unknown-kinds
            keep_first(
                MAX_UNKNOWN_EACH,
                &mut said.unknown,
                place_of_unknown,
                &mut over,
            );
            let membership = &mut said.membership;
            if is_member {
                keep_first(MAX_BY_MEMBER, membership, place_of_membership, &mut over);
            } else if !is_known {
                keep_first(MAX_BY_UNREAD, membership, place_of_membership, &mut over);
                admitting.push(said.membership);
            }
        }

        let (mut led_to, mut chosen) = (BTreeSet::new(), BTreeSet::new());
        for said in admitting {
            let (nodes, membership) = led_to_by(said, &others);
            // spec: MWIR#unknown-kinds
            let unknown = nodes.iter().flat_map(|node| &others[node].unknown);
            let mut unknown: Vec<_> = unknown.copied().collect();
            unknown.sort_by_cached_key(|facts| place_of_unknown(facts));
            unknown.truncate(MAX_UNKNOWN_EACH);
            chosen.extend(membership.iter().chain(&unknown).map(|facts| facts.id()));
            led_to.extend(nodes);
        }
        let mut strangers = Said::default();
        for (signer, said) in others {
            if led_to.contains(&signer) {
                let said = said.membership.iter().chain(&said.unknown);
                let ids = said.map(|facts| facts.id());
                over.extend(ids.filter(|id| !chosen.contains(id)));
            } else {
                strangers.membership.extend(said.membership);
                strangers.unknown.extend(said.unknown);
            }
        }
        let Said {
            mut membership,
            mut unknown,
        } = strangers;
        keep_first(MAX_UNKNOWN, &mut unknown, place_of_unknown, &mut over);
        let by_id = |facts: &Facts| first_by(false, facts.id().as_bytes());
        keep_first(MAX_UNVOUCHED, &mut membership, by_id, &mut over);
        over
    }

    /// The first of some removals that this node held.
    // spec: MSHM#listing-removals
    fn first_held<'a>(&self, removals: &'a [Removed]) -> Option<&'a Removed> {
        removals.iter().min_by_key(|removed| self.held_at(removed))
    }

    pub(crate) fn held_at(&self, removed: &Removed) -> u64 {
        let held = self.saved.statements.get(&removed.statement);
        held.map_or(u64::MAX, |(number, _)| *number)
    }

    /// What people are to be told of, in going from how things stand now to
    /// this.
    // spec: EVT#mesh-events
    fn followed(&self, after: &View, me: NodeId, asked_by: &Asker) -> Vec<Change> {
        let before = &self.view;
        let mut happened = Vec::new();
        for (node, removals) in after.all_removed() {
            let own = removals.iter().any(|removed| removed.signer == me);
            if before.removed(*node).is_empty()
                && (own || before.standing(*node).trusted().is_some())
                && let Some(first) = self.first_held(removals)
            {
                happened.push(Happening::NodeRemoved {
                    node: *node,
                    signer: first.signer,
                    reason: first.removal.reason,
                });
            }
        }
        for (node, removals) in before.all_removed() {
            if after.standing(*node).trusted().is_some()
                && let Some(first) = self.first_held(removals)
            {
                happened.push(Happening::RemovalUndone {
                    node: *node,
                    signer: first.signer,
                });
            }
        }
        // spec: MTRU#removing-a-host-node
        let is_host = after.standing(me).trusted().is_some_and(|own| own.host);
        for (node, removals) in after.unconfirmed() {
            let is_new = !before.unconfirmed().contains_key(node);
            if is_host
                && is_new
                && !self.is_own(*node)
                && !self.is_dismissed(*node)
                && let Some(first) = self.first_held(removals)
            {
                happened.push(Happening::RemovalPending {
                    node: *node,
                    signer: first.signer,
                    reason: first.removal.reason,
                });
            }
        }
        let tell = |what| Change::happened(what, asked_by);
        happened.into_iter().map(tell).collect()
    }

    pub(crate) fn dismiss(&self, node: NodeId, asked_by: &Asker) -> Proposal {
        let changes = vec![
            Change::Dismissed(node),
            Change::happened(Happening::RemovalDismissed { node }, asked_by),
        ];
        Proposal::new(changes, None)
    }

    pub(crate) fn position(&self) -> Position<'_> {
        Position {
            statements: &self.statements,
            view: &self.view,
            own: self.identities(),
        }
    }

    /// The hosts that another node has removed and this one is to remove as well,
    /// since it trusted no other node before the two admitted each other.
    /// `heard` is what the other gave, and `says` is this node's admission of
    /// it.
    // spec: MJN#joining-two-hosts
    pub(crate) fn adopted(
        &self,
        heard: &[Signed],
        says: &Membership,
        from: NodeId,
    ) -> Vec<Removal> {
        let mut statements = self.statements.clone();
        for signed in heard {
            if let Some(said) = signed.statement.membership() {
                statements.insert(signed.id(), signed.statement.signer(), said.clone());
            }
        }
        // It isn't signed yet, and so has no ID.
        statements.insert(UNSIGNED, self.primary(), says.clone());
        let view = statements.seen_by(self.primary());
        let mut adopted = Vec::new();
        for removed in statements.removals_by(from) {
            let node = removed.removal.node;
            let Some(node_type) = view.type_of(&removed.removal).known() else {
                continue;
            };
            if node_type.host && node != from && !self.is_own(node) && view.removed(node).is_empty()
            {
                let reason = removed.removal.reason.unwrap_or(Reason::Revoked);
                adopted.push(Removal {
                    node_type: node_type.into(),
                    reason: node_type.signer.then_some(reason),
                    ..removed.removal
                });
            }
        }
        statements.copies_of(adopted, self.primary())
    }

    /// The statements that have a node trusted here, for a peer that may not
    /// hold them.
    // spec: MWIR#untrusted-nodes
    pub(crate) fn admissions_of(&self, node: NodeId) -> Vec<ToPass> {
        let ids = self.statements.admissions_of(&self.view, node);
        ids.into_iter()
            .filter_map(|id| self.statement(id))
            .collect()
    }
}

/// Changes to go by, and whose they are.
pub(crate) struct Judging<'a> {
    pub(crate) changes: Vec<Change>,
    /// What this node has to say once it goes by all of those, in order.
    pub(crate) says: Vec<Membership>,
    pub(crate) from: Option<ConnectionNumber>,
    pub(crate) asked_by: &'a Asker,
}

impl Default for Judging<'_> {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
            says: Vec::new(),
            from: None,
            asked_by: &Asker::NOBODY,
        }
    }
}

#[cfg(test)]
mod tests;
