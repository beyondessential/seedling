//! What a node knows, kept in step with the state it has saved.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
    ops::Bound,
    sync::Arc,
    time::{Duration, SystemTime},
};

use rand::RngExt;
use snafu::{OptionExt, Snafu};
use tokio::time::Instant;

use crate::{
    address::MAX_LEARNED,
    id::{InviteId, NodeId, StatementId},
    key::IdentityKey,
    secret::{SecretId, StealthSecret},
    state::{
        Asker, Change, Contact, Happening, Heard, HeldAnnouncement, HeldSecret, Invite,
        LearnedAddress, ReachedAddress, RunningTime, Saved, State, StateError, announcement_number,
    },
    statement::{
        Admission, Announcement, Content, LatestSecret, Membership, Reason, Removal, Signed,
    },
    trust::{
        Choices, NodeType, Plan, Position, Removed, ReviewError, Standing, Statements, UNSIGNED,
        View,
    },
};

/// Which connection something came by.
///
/// Each is of one connection and never another, unlike `noq`'s own ID for one.
pub(crate) type ConnectionNumber = u64;

/// How many statements of a stealth secret that a node cannot act on it keeps
/// to pass on.
// spec: MWIR#stealth-secret-statements
const MAX_LIMITED_SECRETS: usize = 16;

// spec: MWIR#unknown-kinds
const MAX_UNKNOWN: usize = 64;

/// How many secret endings to keep once this node holds nothing they name, for
/// those that still do.
const MAX_ENDINGS: usize = 16;

/// How many membership statements to keep from signers that would not be trusted
/// even if nothing were removed.
// spec: MWIR#kept-membership-statements
const MAX_UNVOUCHED: usize = 1024;

/// How long a node goes unheard before it is dormant.
// spec: MTRU#dormant-node
const DORMANT_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);

// spec: MCON#learned-addresses
const LEARNED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Snafu)]
pub enum BookError {
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("a counter has reached the highest number there is"))]
    CounterSpent,
}

/// A statement to pass on.
#[derive(Clone, Debug)]
struct Passing {
    signed: Signed,
    from: Option<ConnectionNumber>,
}

/// Which of the two sets that are compared apart a statement is in, for one
/// connection.
// spec: MWIR#held-statements
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Set {
    Main,
    /// The admissions of device members that are neither end.
    Member,
}

impl Set {
    pub(crate) fn of(signed: &Signed, ends: [NodeId; 2]) -> Self {
        match signed.statement.unlimited() {
            Content::Membership(said) => {
                let is_plain = said.removes.is_empty() && !said.admits_others;
                let is_member = |admission: &Admission| {
                    admission.node_type == NodeType::DEVICE_MEMBER
                        && !ends.contains(&admission.node)
                };
                match is_plain && said.admits.iter().all(is_member) {
                    true => Self::Member,
                    false => Self::Main,
                }
            }
            _ => Self::Main,
        }
    }
}

pub(crate) struct Book {
    state: Arc<dyn State>,
    saved: Saved,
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
    /// Whether the node has left the mesh this is of. Nothing is saved from
    /// then on, since what is saved is of another mesh.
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

impl Book {
    pub(crate) fn open(state: Arc<dyn State>) -> Result<Self, StateError> {
        let saved = state.load()?;
        if saved.identities.is_empty() {
            return Err(StateError::load("no mesh has been begun"));
        }
        for signed in saved.seen.values() {
            if !matches!(signed.statement.unlimited(), Content::MeshKey(_)) {
                return Err(StateError::load("not a mesh key statement"));
            }
        }
        if saved
            .announcements
            .values()
            .any(|held| held.number().is_none())
        {
            return Err(StateError::load("not an announcement"));
        }

        let mut book = Self {
            state,
            statements: Statements::default(),
            view: View::default(),
            dormant: BTreeSet::new(),
            passing: BTreeMap::new(),
            numbers: HashMap::new(),
            revision: 1,
            ran_before: saved.ran,
            opened: Instant::now(),
            left: false,
            saved,
        };
        let mut statements: Vec<_> = book.saved.statements.values().cloned().collect();
        statements.sort_by_key(|(number, _)| *number);
        let statements = statements.into_iter().map(|(_, signed)| signed);
        let others = book
            .saved
            .secrets
            .iter()
            .filter_map(|held| held.signed.clone())
            .chain(book.saved.limited_secrets.iter().cloned())
            .chain(
                book.saved
                    .announcements
                    .values()
                    .map(|held| held.newest.clone()),
            )
            .collect::<Vec<_>>();
        for signed in statements.chain(others) {
            if let Some(said) = membership(&signed) {
                book.statements
                    .insert(signed.id(), signed.statement.signer(), said.clone());
            }
            book.pass_on(signed, None);
        }
        book.view = book.statements.seen_by(book.primary());
        book.dormant = book.now_dormant();
        Ok(book)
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

    /// Save changes, and only then take them up.
    // spec: MPRC#mesh-directory-contents
    fn commit(
        &mut self,
        changes: &[Change],
        from: Option<ConnectionNumber>,
    ) -> Result<(), StateError> {
        if self.left {
            return Err(StateError::save("the node has left this mesh"));
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.state.save(changes)?;
        for change in changes {
            self.take_up(change, from);
        }
        Ok(())
    }

    /// Save the changes by which the node goes into another mesh. Nothing can
    /// be saved through this book any longer.
    // spec: MJN#leaving
    pub(crate) fn leave(
        &mut self,
        mut changes: Vec<Change>,
        asked_by: &Asker,
    ) -> Result<(), StateError> {
        if self.left {
            return Err(StateError::save("the node has left this mesh"));
        }
        changes.extend(self.cancelling(asked_by));
        self.state.save(&changes)?;
        self.left = true;
        Ok(())
    }

    /// What cancels every invite there is.
    // spec: MSHM#listing-invites
    pub(crate) fn cancelling(&self, asked_by: &Asker) -> Vec<Change> {
        let cancel = |invite: &Invite| {
            [
                Change::InviteEnded(invite.id),
                Change::Happened {
                    what: Happening::InviteCancelled { invite: invite.id },
                    asked_by: asked_by.clone(),
                },
            ]
        };
        self.invites().flat_map(cancel).collect()
    }

    pub(crate) fn has_left(&self) -> bool {
        self.left
    }

    fn take_up(&mut self, change: &Change, from: Option<ConnectionNumber>) {
        match change {
            Change::Secret(held) => {
                if let Some(signed) = &held.signed {
                    self.pass_on(signed.clone(), from);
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
                    self.pass_on(signed.clone(), from);
                }
            }
            Change::Announcement(held) => {
                let node = held.newest.statement.signer();
                if let Some(old) = self.saved.announcements.get(&node) {
                    self.stop_passing(old.newest.id());
                }
                self.pass_on(held.newest.clone(), from);
            }
            Change::Statement(signed) => {
                // What this node signs over something a peer has passed on is
                // news to that peer too.
                let own = self.saved.identities.contains(&signed.statement.signer());
                self.pass_on(signed.clone(), from.filter(|_| !own));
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

    fn pass_on(&mut self, signed: Signed, from: Option<ConnectionNumber>) {
        if self.numbers.contains_key(&signed.id()) {
            return;
        }
        self.revision += 1;
        self.numbers.insert(signed.id(), self.revision);
        self.passing.insert(self.revision, Passing { signed, from });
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
    ) -> Vec<Signed> {
        let mut passing: Vec<_> = self
            .passing
            .range((Bound::Excluded(after), Bound::Included(to)))
            .filter(|(_, passing)| connection.is_none() || passing.from != connection)
            .map(|(_, passing)| passing.signed.clone())
            .collect();
        passing.sort_by_key(|signed| !goes_first(signed));
        passing
    }

    /// The IDs of every statement that is passed on, by the set each is in for a
    /// connection between these two.
    // spec: MWIR#held-statements
    pub(crate) fn held(&self, ends: [NodeId; 2]) -> impl Iterator<Item = (Set, StatementId)> {
        self.passing
            .values()
            .map(move |passing| (Set::of(&passing.signed, ends), passing.signed.id()))
    }

    pub(crate) fn holds(&self, id: StatementId) -> bool {
        self.numbers.contains_key(&id)
    }
}

/// Whether other statements can be judged by this one, so that it goes ahead of
/// them.
// spec: MWIR#statement-streams
// spec: MWIR#secret-endings
fn goes_first(signed: &Signed) -> bool {
    signed.statement.is_membership()
        || matches!(signed.statement.unlimited(), Content::SecretEnding(_))
}

/// What a statement says of who belongs to the mesh, if it is to be acted on.
// spec: MWIR#unknown-fields
fn membership(signed: &Signed) -> Option<&Membership> {
    match signed.statement.understood()? {
        Content::Membership(said) => Some(said),
        _ => None,
    }
}

/// Mesh keys.
impl Book {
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
        self.commit(&[Change::Counter { identity, counter }], None)?;
        Ok(counter)
    }

    pub(crate) fn counter(&self, identity: NodeId) -> u64 {
        self.saved.counters.get(&identity).copied().unwrap_or(0)
    }

    /// The statement with the highest counter seen from a peer.
    pub(crate) fn highest_seen(&self, peer: NodeId) -> Option<(u64, &Signed)> {
        let signed = self.saved.seen.get(&peer)?;
        match signed.statement.unlimited() {
            Content::MeshKey(said) => Some((said.counter, signed)),
            _ => None,
        }
    }

    // spec: MIDN#counters
    pub(crate) fn note_seen(&mut self, signed: Signed) -> Result<(), StateError> {
        self.commit(&[Change::Seen(signed)], None)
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

    /// Hold a stealth secret, and say whether that changed anything.
    pub(crate) fn hold_secret(
        &mut self,
        held: HeldSecret,
        from: Option<ConnectionNumber>,
        asked_by: Option<&Asker>,
    ) -> Result<bool, StateError> {
        if self.saved.retired.contains(&held.secret.id()) {
            return Ok(false);
        }
        let already = self
            .secrets()
            .iter()
            .find(|other| other.secret == held.secret);
        if already.is_some_and(|already| held.signed.is_none() || already.signed.is_some()) {
            return Ok(false);
        }
        let mut changes = vec![Change::Secret(held)];
        changes.extend(asked_by.map(|asker| Change::Happened {
            what: Happening::SecretRotated,
            asked_by: asker.clone(),
        }));
        self.commit(&changes, from)?;
        Ok(true)
    }

    /// Keep a secret's statement only to pass it on.
    // spec: MWIR#unknown-fields
    pub(crate) fn hold_limited_secret(
        &mut self,
        signed: Signed,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        if self.holds(signed.id()) {
            return Ok(false);
        }
        // spec: MWIR#stealth-secret-statements
        let mut kept = self.saved.limited_secrets.clone();
        kept.push(signed);
        kept.drain(..kept.len().saturating_sub(MAX_LIMITED_SECRETS));
        self.commit(&[Change::LimitedSecrets(kept)], from)?;
        Ok(true)
    }

    /// Stop accepting former secrets, and say how many that was. The current
    /// one is never retired.
    // spec: MCON#rotation
    pub(crate) fn retire(&mut self, listed: &[SecretId]) -> Result<usize, StateError> {
        let former: Vec<_> = self
            .secrets()
            .iter()
            .skip(1)
            .map(|held| held.secret.id())
            .filter(|id| listed.contains(id))
            .collect();
        let changes: Vec<_> = former.iter().copied().map(Change::Retired).collect();
        self.commit(&changes, None)?;
        Ok(former.len())
    }

    fn endings(&self) -> impl Iterator<Item = (StatementId, &Vec<SecretId>)> {
        self.saved
            .statements
            .iter()
            .filter_map(|(id, (_, signed))| match signed.statement.understood() {
                Some(Content::SecretEnding(said)) => Some((*id, &said.secrets)),
                _ => None,
            })
    }

    /// Every secret that a host signer has ended.
    // spec: MCON#rotation
    pub(crate) fn ended(&self) -> Vec<SecretId> {
        self.endings()
            .flat_map(|(_, named)| named.iter().copied())
            .collect()
    }

    /// Keep an ending to act on and pass on. The oldest of those that name
    /// nothing held here make way.
    // spec: MWIR#secret-endings
    pub(crate) fn hold_ending(
        &mut self,
        signed: Signed,
        from: Option<ConnectionNumber>,
        happened: Option<(usize, &Asker)>,
    ) -> Result<bool, StateError> {
        if self.holds(signed.id()) {
            return Ok(false);
        }
        let mut done: Vec<_> = self
            .endings()
            .filter(|(_, named)| {
                let mut held = self.secrets().iter().map(|held| held.secret.id());
                !held.any(|held| named.contains(&held))
            })
            .map(|(id, _)| (self.saved.statements[&id].0, id))
            .collect();
        done.sort();
        let over = (done.len() + 1).saturating_sub(MAX_ENDINGS);
        let mut changes = vec![Change::Statement(signed)];
        changes.extend(done[..over].iter().map(|(_, id)| Change::Dropped(*id)));
        changes.extend(happened.map(|(count, asker)| Change::Happened {
            what: Happening::FormerSecretsEnded { count },
            asked_by: asker.clone(),
        }));
        self.commit(&changes, from)?;
        Ok(true)
    }

    pub(crate) fn retired(&self) -> &BTreeSet<SecretId> {
        &self.saved.retired
    }

    /// The former secrets that every trusted node but those that are dormant is
    /// known to hold a later one than.
    // spec: MCON#rotation
    pub(crate) fn outdated(&self) -> Vec<SecretId> {
        self.secrets()
            .iter()
            .skip(1)
            .filter(|former| {
                self.others()
                    .filter(|(node, _)| !self.dormant.contains(node))
                    .all(|(node, _)| {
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

    /// Save how long the node has been running.
    // spec: MTRU#nodes-not-heard-from
    pub(crate) fn note_running(&mut self) -> Result<(), StateError> {
        self.commit(&[Change::Ran(self.ran())], None)
    }

    /// The newest announcement by a node that can be acted on.
    pub(crate) fn announced(&self, node: NodeId) -> Option<&Announcement> {
        let held = self.saved.announcements.get(&node)?;
        let signed = held.understood.as_ref().unwrap_or(&held.newest);
        match signed.statement.understood()? {
            Content::Announcement(said) => Some(said),
            _ => None,
        }
    }

    /// Hold announcements, each in place of any earlier one by its signer, and
    /// say whether that changed anything.
    // spec: MCON#finding-peers
    pub(crate) fn hold_announcements(
        &mut self,
        heard: Vec<Signed>,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        let mut held: BTreeMap<NodeId, HeldAnnouncement> = BTreeMap::new();
        for signed in heard {
            let node = signed.statement.signer();
            let before = held
                .get(&node)
                .or_else(|| self.saved.announcements.get(&node));
            if before.is_some_and(|held| announcement_number(&signed) <= held.number()) {
                continue;
            }
            let after = HeldAnnouncement::after(before.cloned(), signed);
            held.insert(node, after);
        }
        if held.is_empty() {
            return Ok(false);
        }

        // spec: MTRU#nodes-not-heard-from
        let heard = Heard {
            at: self.ran(),
            clock: Some(SystemTime::now()),
        };
        let changes: Vec<_> = held
            .into_iter()
            .flat_map(|(node, held)| {
                [
                    Change::Announcement(Box::new(held)),
                    Change::Heard { node, heard },
                ]
            })
            .collect();
        self.commit(&changes, from)?;
        Ok(true)
    }

    pub(crate) fn heard(&self, node: NodeId) -> Option<Heard> {
        self.saved.heard.get(&node).copied()
    }

    pub(crate) fn is_dormant(&self, node: NodeId) -> bool {
        self.dormant.contains(&node)
    }

    // spec: MTRU#dormant-node
    fn now_dormant(&self) -> BTreeSet<NodeId> {
        let now = self.ran();
        self.others()
            .map(|(node, _)| node)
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
    pub(crate) fn note_met(
        &mut self,
        node: NodeId,
        reached: Option<ReachedAddress>,
    ) -> Result<(), StateError> {
        let mut contact = self.contact(node).cloned().unwrap_or_default();
        if let Some(reached) = reached {
            contact = contact.and_at(reached);
        }
        contact.last_connected = Some(SystemTime::now());
        contact.idle = false;
        self.commit(&[Change::Contact { node, contact }], None)
    }

    /// Note that the last connection with a node has closed, or that it could
    /// not be reached.
    pub(crate) fn note_apart(
        &mut self,
        node: NodeId,
        idle: bool,
        was_open: bool,
    ) -> Result<(), StateError> {
        let Some(contact) = self.contact(node) else {
            return Ok(());
        };
        if !was_open && contact.idle == idle {
            return Ok(());
        }
        let mut contact = contact.clone();
        contact.idle = idle;
        if was_open {
            contact.last_connected = Some(SystemTime::now());
        }
        self.commit(&[Change::Contact { node, contact }], None)
    }

    /// Every address or name held for a node known to be a host, whether it is
    /// still trusted or not.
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
    pub(crate) fn see_at(&mut self, seen: &[SocketAddr]) -> Result<bool, StateError> {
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
            return Ok(false);
        }
        let addresses = |learned: &[LearnedAddress]| -> BTreeSet<_> {
            learned.iter().map(|held| held.address).collect()
        };
        let changed = addresses(&learned) != addresses(&self.saved.learned);
        self.commit(&[Change::Learned(learned)], None)?;
        Ok(changed)
    }
}

/// Invites.
impl Book {
    pub(crate) fn invites(&self) -> impl Iterator<Item = &Invite> {
        self.saved.invites.values()
    }

    pub(crate) fn invite(&self, id: InviteId) -> Option<&Invite> {
        self.saved.invites.get(&id)
    }

    pub(crate) fn hold_invite(
        &mut self,
        invite: Invite,
        issued: Option<&Asker>,
    ) -> Result<(), StateError> {
        let mut changes = vec![Change::Invite(invite.clone())];
        changes.extend(issued.map(|asker| Change::Happened {
            what: Happening::InviteIssued {
                invite: invite.id,
                node_type: invite.node_type,
                expires_at: invite.expires_at,
            },
            asked_by: asker.clone(),
        }));
        self.commit(&changes, None)
    }

    /// Forget an invite, which was cancelled where someone asked for it.
    pub(crate) fn end_invite(
        &mut self,
        id: InviteId,
        cancelled: Option<&Asker>,
    ) -> Result<bool, StateError> {
        if self.invite(id).is_none() {
            return Ok(false);
        }
        let mut changes = vec![Change::InviteEnded(id)];
        changes.extend(cancelled.map(|asker| Change::Happened {
            what: Happening::InviteCancelled { invite: id },
            asked_by: asker.clone(),
        }));
        self.commit(&changes, None)?;
        Ok(true)
    }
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

    pub(crate) fn signed(&self, id: StatementId) -> Option<&Signed> {
        self.saved.statements.get(&id).map(|(_, signed)| signed)
    }

    /// Hold membership statements, and those of kinds not known here, that a
    /// peer passed on. Whatever follows from them is saved along with them.
    // spec: MWIR#kept-membership-statements
    // spec: MWIR#unknown-kinds
    pub(crate) fn hear(
        &mut self,
        primary: &IdentityKey,
        heard: Vec<Signed>,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        let changes = self.new_among(heard);
        if changes.is_empty() {
            return Ok(false);
        }
        let judging = Judging {
            changes,
            from,
            ..Judging::default()
        };
        self.judge(primary, judging)?;
        Ok(true)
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

    /// Save changes along with everything that follows from them for whom this
    /// node trusts. `primary` is the identity it is to judge and sign as from
    /// then on.
    pub(crate) fn judge(
        &mut self,
        primary: &IdentityKey,
        judging: Judging<'_>,
    ) -> Result<(), StateError> {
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
                    let said = membership(signed)?.clone();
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
        if let Some(said) = says.filter(|said| !said.is_empty()) {
            let id = sign(&said);
            statements.hear([(id, me, said)], me, &mut view, &mut sign);
        }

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
        let dropped = self.over_limits(&changes, &statements, me);
        for id in &dropped {
            statements.remove(*id);
        }
        if !dropped.is_empty() {
            view = statements.seen_by(me);
        }
        changes.extend(dropped.into_iter().map(Change::Dropped));
        changes.extend(self.followed(&view, me, asked_by));

        self.commit(&changes, from)?;
        self.statements = statements;
        self.view = view;
        Ok(())
    }

    /// The statements to let go of, the longest held first.
    fn over_limits(
        &self,
        changes: &[Change],
        statements: &Statements,
        me: NodeId,
    ) -> Vec<StatementId> {
        let mut held: Vec<_> = self.saved.statements.values().collect();
        held.sort_by_key(|(number, _)| *number);
        let new = changes.iter().filter_map(|change| match change {
            Change::Statement(signed) => Some(signed),
            _ => None,
        });
        let all: Vec<_> = held.iter().map(|(_, signed)| signed).chain(new).collect();
        let over = |most: usize, counted: &dyn Fn(&Signed) -> bool| {
            let counted: Vec<_> = all.iter().filter(|signed| counted(signed)).collect();
            let over = counted.len().saturating_sub(most);
            let over = counted[..over].iter().map(|signed| signed.id());
            over.collect::<Vec<_>>()
        };
        // spec: MWIR#unknown-kinds
        let mut dropped = over(MAX_UNKNOWN, &|signed| {
            *signed.statement.unlimited() == Content::Unknown
        });
        // spec: MWIR#kept-membership-statements
        let memberships = all.iter().filter(|signed| signed.statement.is_membership());
        if memberships.count() > MAX_UNVOUCHED {
            let vouched = statements.vouched_for(me);
            dropped.extend(over(MAX_UNVOUCHED, &|signed| {
                let signer = signed.statement.signer();
                signed.statement.is_membership()
                    && !vouched.contains_key(&signer)
                    && !self.is_own(signer)
            }));
        }
        dropped
    }

    /// The first of some removals that this node held.
    // spec: MSHM#listing-removals
    pub(crate) fn first_held<'a>(&self, removals: &'a [Removed]) -> Option<&'a Removed> {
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
        let tell = |what| Change::Happened {
            what,
            asked_by: asked_by.clone(),
        };
        happened.into_iter().map(tell).collect()
    }

    pub(crate) fn dismiss(&mut self, node: NodeId, asked_by: &Asker) -> Result<(), StateError> {
        let changes = [
            Change::Dismissed(node),
            Change::Happened {
                what: Happening::RemovalDismissed { node },
                asked_by: asked_by.clone(),
            },
        ];
        self.commit(&changes, None)
    }

    // spec: MSHM#reviewing-a-removal
    pub(crate) fn plan(&self, node: NodeId, choices: &Choices) -> Result<Plan, ReviewError> {
        self.position().plan(node, choices)
    }

    pub(crate) fn position(&self) -> Position<'_> {
        Position {
            statements: &self.statements,
            view: &self.view,
            me: self.primary(),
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
            if let Some(said) = membership(signed) {
                statements.insert(signed.id(), signed.statement.signer(), said.clone());
            }
        }
        // It isn't signed yet, and so has no ID.
        statements.insert(UNSIGNED, self.primary(), says.clone());
        let view = statements.seen_by(self.primary());
        let mut adopted = BTreeMap::new();
        for removed in statements.removals_by(from) {
            let node = removed.removal.node;
            let node_type = view.type_of(&removed.removal);
            if node_type.host && node != from && !self.is_own(node) && view.removed(node).is_empty()
            {
                let reason = removed.removal.reason.unwrap_or(Reason::Revoked);
                adopted.entry(node).or_insert(Removal {
                    node,
                    node_type,
                    reason: node_type.signer.then_some(reason),
                });
            }
        }
        adopted.into_values().collect()
    }

    /// The statements that have a node trusted here, for a peer that may not
    /// hold them.
    // spec: MWIR#untrusted-nodes
    pub(crate) fn admissions_of(&self, node: NodeId) -> Vec<Signed> {
        let ids = self.statements.admissions_of(&self.view, node);
        ids.into_iter()
            .filter_map(|id| self.signed(id).cloned())
            .collect()
    }
}

/// Changes to go by, and whose they are.
pub(crate) struct Judging<'a> {
    pub(crate) changes: Vec<Change>,
    /// What this node has to say once it goes by all of those.
    pub(crate) says: Option<Membership>,
    pub(crate) from: Option<ConnectionNumber>,
    pub(crate) asked_by: &'a Asker,
}

impl Default for Judging<'_> {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
            says: None,
            from: None,
            asked_by: &Asker::NOBODY,
        }
    }
}

#[cfg(test)]
mod tests;
