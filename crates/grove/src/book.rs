//! What a node knows, kept in step with the state it has saved.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
    ops::Bound,
    sync::Arc,
    time::{Duration, SystemTime},
};

use rand::{Rng, RngExt};
use snafu::{OptionExt, Snafu};
use tokio::time::Instant;

use crate::{
    address::MAX_LEARNED,
    id::{InviteId, MeshId, NodeId, StatementId},
    key::IdentityKey,
    secret::{SecretId, StealthSecret},
    state::{
        Asker, Change, Contact, Happening, Heard, HeldAnnouncement, HeldSecret, Invite,
        LearnedAddress, ReachedAddress, RunningTime, Saved, State, StateError, announcement_number,
    },
    statement::{Announcement, Approval, Content, LatestSecret, Signed},
    trust::{
        Assessment, Choices, Decision, EntryState, NodeType, Plan, Position, ReviewError, Standing,
        Standpoint, Subject, TrustList,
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

/// How many trust statements to keep from signers that nothing vouches for.
// spec: MWIR#kept-trust-statements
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
    /// The approvals of members that are neither end.
    Member,
}

impl Set {
    pub(crate) fn of(signed: &Signed, ends: [NodeId; 2]) -> Self {
        match signed.statement.unlimited() {
            Content::Approval(said) if !said.node_type.signer && !ends.contains(&said.node) => {
                Self::Member
            }
            _ => Self::Main,
        }
    }
}

pub(crate) struct Book {
    state: Arc<dyn State>,
    saved: Saved,
    list: TrustList,
    standpoint: Standpoint,
    assessment: Assessment,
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
// spec: MESH#node-types
pub(crate) fn mesh_of_one(identity: &IdentityKey) -> (MeshId, Vec<Change>) {
    let mut mesh = [0; MeshId::LEN];
    rand::rng().fill_bytes(&mut mesh);
    let mesh = MeshId::from_bytes(mesh);
    let node = identity.node_id();
    let node_type = NodeType::HOST_SIGNER;
    let changes = vec![
        Change::Cleared,
        Change::Identities(vec![node]),
        Change::Mesh(mesh),
        Change::Root { node, node_type },
        Change::Statement(Signed::by(
            identity,
            mesh,
            Content::Approval(Approval {
                node,
                node_type,
                admitted_by: node,
            }),
        )),
        Change::Secret(HeldSecret {
            number: 0,
            secret: StealthSecret::generate(),
            signed: None,
        }),
    ];
    (mesh, changes)
}

impl Book {
    pub(crate) fn open(state: Arc<dyn State>) -> Result<Self, StateError> {
        let saved = state.load()?;
        if saved.mesh.is_none() || saved.identities.is_empty() {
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
            list: TrustList::default(),
            standpoint: Standpoint {
                own: saved.identities.iter().copied().collect(),
                roots: saved.roots.clone(),
                decisions: saved.decisions.clone(),
                heard: saved
                    .announcements
                    .iter()
                    .filter_map(|(node, held)| Some((*node, held.number()?)))
                    .collect(),
            },
            assessment: Assessment::default(),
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
            book.list_statement(&signed);
            book.pass_on(signed, None);
        }
        book.assessment = book.list.assess(&book.standpoint);
        book.dormant = book.now_dormant();
        // Whatever could have been settled between the last change and the end
        // of the last run is settled now.
        book.judge(vec![], None, &Asker::NOBODY)?;
        Ok(book)
    }

    /// Goes up with each statement that comes to be passed on, and each secret
    /// that is retired.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn mesh(&self) -> MeshId {
        self.saved.mesh.expect("checked when the book was opened")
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
    // spec: MWIR#admission-grants
    // spec: MSHM#listing-invites
    pub(crate) fn leave(
        &mut self,
        mut changes: Vec<Change>,
        used: Option<InviteId>,
        asked_by: &Asker,
    ) -> Result<(), StateError> {
        if self.left {
            return Err(StateError::save("the node has left this mesh"));
        }
        let cancelled = self.invites().filter(|invite| Some(invite.id) != used);
        changes.extend(cancelled.map(|invite| Change::Happened {
            what: Happening::InviteCancelled { invite: invite.id },
            asked_by: asked_by.clone(),
        }));
        self.state.save(&changes)?;
        self.left = true;
        Ok(())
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
                if let Some(number) = held.number() {
                    self.standpoint.heard.insert(node, number);
                }
            }
            Change::Statement(signed) => {
                self.list_statement(signed);
                self.pass_on(signed.clone(), from);
            }
            Change::Dropped(id) => {
                self.list.remove(*id);
                self.standpoint.decisions.remove(id);
                self.stop_passing(*id);
            }
            Change::Decided { entry, decision } => {
                self.standpoint.decisions.insert(*entry, *decision);
            }
            Change::Root { node, node_type } => {
                self.standpoint.roots.insert(*node, *node_type);
            }
            Change::Identities(identities) => {
                self.standpoint.own = identities.iter().copied().collect();
            }
            Change::Heard { node, .. } => {
                self.dormant.remove(node);
            }
            Change::Happened { .. } => return,
            Change::Cleared
            | Change::Mesh(_)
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

    fn list_statement(&mut self, signed: &Signed) {
        let statement = &signed.statement;
        // spec: MWIR#unknown-fields
        if let Some(content) = statement.understood() {
            self.list
                .insert(statement.id(), statement.signer(), content);
        }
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
    let said = signed.statement.unlimited();
    said.is_about_trust() || matches!(said, Content::SecretEnding(_))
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

    /// Whether announcements by a node are taken in.
    // spec: MTRU#devices-not-heard-from-for-a-year
    pub(crate) fn may_announce(&self, node: NodeId) -> bool {
        match self.standing(node) {
            Standing::Trusted(_) => true,
            Standing::Distrusted => self
                .assessment
                .applied_against(node)
                .filter_map(|id| self.list.entry(id))
                .any(|entry| entry.last_heard.is_some()),
            Standing::Departed | Standing::Unknown => false,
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

        // spec: MTRU#devices-not-heard-from-for-a-year
        let lapses = self
            .list
            .entries()
            .any(|(_, entry)| entry.last_heard.is_some() && held.contains_key(&entry.node));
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
        if lapses {
            self.judge(changes, from, &Asker::NOBODY)?;
        } else {
            self.commit(&changes, from)?;
        }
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

    /// Look again at which nodes are dormant, and at what follows from it.
    pub(crate) fn look_for_dormant(&mut self) -> Result<bool, StateError> {
        let dormant = self.now_dormant();
        if dormant == self.dormant {
            return Ok(false);
        }
        self.dormant = dormant;
        self.judge(vec![], None, &Asker::NOBODY)?;
        Ok(true)
    }

    pub(crate) fn contact(&self, node: NodeId) -> Option<&Contact> {
        self.saved.contacts.get(&node)
    }

    /// Remember where a node was reached.
    // spec: MCON#finding-peers
    pub(crate) fn note_reached(
        &mut self,
        node: NodeId,
        reached: ReachedAddress,
    ) -> Result<(), StateError> {
        let contact = self.contact(node).cloned().unwrap_or_default();
        let mut contact = contact.and_at(reached);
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
        self.assessment
            .known()
            .iter()
            .filter(|(node, node_type)| node_type.host && !self.standpoint.own.contains(node))
            .map(|(node, _)| *node)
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
        self.assessment.standing(node)
    }

    /// Every trusted node that isn't this one.
    pub(crate) fn others(&self) -> impl Iterator<Item = (NodeId, NodeType)> {
        self.assessment
            .trusted()
            .iter()
            .filter(|(node, _)| !self.standpoint.own.contains(node))
            .map(|(node, node_type)| (*node, *node_type))
    }

    pub(crate) fn assessment(&self) -> &Assessment {
        &self.assessment
    }

    pub(crate) fn list(&self) -> &TrustList {
        &self.list
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = NodeId> {
        self.standpoint
            .roots
            .keys()
            .copied()
            .filter(|root| self.assessment.applied_against(*root).next().is_none())
    }

    pub(crate) fn identities(&self) -> &[NodeId] {
        &self.saved.identities
    }

    pub(crate) fn signed(&self, id: StatementId) -> Option<&Signed> {
        self.saved.statements.get(&id).map(|(_, signed)| signed)
    }

    /// Hold trust statements, and those of kinds not known here, that a peer
    /// passed on. Whatever follows from them is saved along with them.
    // spec: MWIR#kept-trust-statements
    // spec: MWIR#unknown-kinds
    pub(crate) fn hear(
        &mut self,
        heard: Vec<Signed>,
        from: Option<ConnectionNumber>,
    ) -> Result<bool, StateError> {
        let mut new = BTreeSet::new();
        let changes: Vec<_> = heard
            .into_iter()
            .filter(|signed| signed.statement.mesh() == self.mesh())
            .filter(|signed| !self.holds(signed.id()) && new.insert(signed.id()))
            .map(Change::Statement)
            .collect();
        if changes.is_empty() {
            return Ok(false);
        }
        self.judge(changes, from, &Asker::NOBODY)?;
        Ok(true)
    }

    /// Save changes along with everything that follows from them for whom this
    /// node trusts.
    pub(crate) fn judge(
        &mut self,
        mut changes: Vec<Change>,
        from: Option<ConnectionNumber>,
        asked_by: &Asker,
    ) -> Result<(), StateError> {
        let mut standpoint = self.standpoint.clone();
        let mut added = Vec::new();
        for change in &changes {
            match change {
                Change::Statement(signed) => {
                    if !self.saved.statements.contains_key(&signed.id()) {
                        added.push(signed.id());
                        self.list_statement(signed);
                    }
                }
                Change::Decided { entry, decision } => {
                    standpoint.decisions.insert(*entry, *decision);
                }
                Change::Root { node, node_type } => {
                    standpoint.roots.insert(*node, *node_type);
                }
                Change::Identities(identities) => {
                    standpoint.own = identities.iter().copied().collect();
                }
                Change::Announcement(held) => {
                    if let Some(number) = held.number() {
                        standpoint
                            .heard
                            .insert(held.newest.statement.signer(), number);
                    }
                }
                _ => {}
            }
        }

        let (assessment, settled) =
            self.list
                .settle(&mut standpoint, &self.dormant, &self.assessment);
        changes.extend(
            settled
                .new_roots
                .iter()
                .map(|(node, node_type)| Change::Root {
                    node: *node,
                    node_type: *node_type,
                }),
        );
        changes.extend(settled.accepted.iter().map(|entry| Change::Decided {
            entry: *entry,
            decision: Decision::Accepted,
        }));
        // spec: MTRU#nodes-not-heard-from
        let at = self.ran();
        let told = |node: &NodeId| {
            let hears =
                |change: &Change| matches!(change, Change::Heard { node: of, .. } if of == node);
            self.saved.heard.contains_key(node) || changes.iter().any(hears)
        };
        let first_held: Vec<_> = assessment
            .known()
            .keys()
            .filter(|node| !told(node))
            .map(|node| Change::Heard {
                node: *node,
                heard: Heard { at, clock: None },
            })
            .collect();
        changes.extend(first_held);
        changes.extend(self.over_limits(&changes, &assessment));
        changes.extend(self.followed(&assessment, asked_by));

        match self.commit(&changes, from) {
            Ok(()) => {
                self.assessment = assessment;
                Ok(())
            }
            Err(error) => {
                for id in added {
                    self.list.remove(id);
                }
                Err(error)
            }
        }
    }

    /// The statements to let go of, the longest held first.
    fn over_limits(&self, changes: &[Change], assessment: &Assessment) -> Vec<Change> {
        let held = self.saved.statements.values();
        let mut held: Vec<_> = held.map(|(number, signed)| (*number, signed)).collect();
        held.sort_by_key(|(number, _)| *number);
        let new = changes.iter().filter_map(|change| match change {
            Change::Statement(signed) => Some(signed),
            _ => None,
        });
        let all: Vec<_> = held
            .into_iter()
            .map(|(_, signed)| signed)
            .chain(new)
            .collect();
        let over = |most: usize, counted: &dyn Fn(&Signed) -> bool| {
            let counted: Vec<_> = all.iter().filter(|signed| counted(signed)).collect();
            let over = counted.len().saturating_sub(most);
            counted[..over]
                .iter()
                .map(|signed| Change::Dropped(signed.id()))
                .collect::<Vec<_>>()
        };
        // spec: MWIR#unknown-kinds
        let mut dropped = over(MAX_UNKNOWN, &|signed| {
            *signed.statement.unlimited() == Content::Unknown
        });
        // spec: MWIR#kept-trust-statements
        dropped.extend(over(MAX_UNVOUCHED, &|signed| {
            let signer = signed.statement.signer();
            signed.statement.unlimited().is_about_trust()
                && assessment.known_type(signer).is_none()
                && !self.standpoint.own.contains(&signer)
        }));
        dropped
    }

    /// What people are to be told of, in going from how things stand now to
    /// this.
    fn followed(&self, after: &Assessment, asked_by: &Asker) -> Vec<Change> {
        let is_host = self
            .identities()
            .iter()
            .any(|own| after.standing(*own).trusted().is_some_and(|own| own.host));
        after
            .states()
            .iter()
            .filter_map(|(id, state)| {
                let before = self.assessment.state(*id);
                let entry = self.list.entry(*id)?;
                let (node, entry, signer) = (entry.node, *id, entry.signer);
                let what = match (before, *state) {
                    (Some(EntryState::Applied), EntryState::Applied) => return None,
                    (_, EntryState::Applied) => Happening::NodeDistrusted {
                        node,
                        entry,
                        signer,
                    },
                    (Some(EntryState::Applied), EntryState::Disregarded) => {
                        Happening::EntryUndone {
                            node,
                            entry,
                            signer,
                        }
                    }
                    // spec: MTRU#distrust-entries
                    (before, EntryState::Pending)
                        if is_host && before != Some(EntryState::Pending) =>
                    {
                        Happening::EntryPending {
                            node,
                            entry,
                            signer,
                        }
                    }
                    _ => return None,
                };
                Some(Change::Happened {
                    what,
                    asked_by: asked_by.clone(),
                })
            })
            .collect()
    }

    // spec: MSHM#reviewing-a-removal
    pub(crate) fn plan(
        &self,
        signer: NodeId,
        subject: Subject,
        choices: &Choices,
    ) -> Result<Plan, ReviewError> {
        Position {
            list: &self.list,
            standpoint: &self.standpoint,
            dormant: &self.dormant,
            now: &self.assessment,
            mesh: self.mesh(),
            signer,
        }
        .plan(subject, choices)
    }

    /// The approvals of a node and of each signer in the line above it, up to
    /// the one that began the mesh.
    // spec: MTRU#trust-roots
    // spec: MWIR#untrusted-nodes
    pub(crate) fn line_of(&self, node: NodeId) -> Vec<Signed> {
        let mut line = Vec::new();
        let mut passed = BTreeSet::new();
        let mut next = Some(node);
        while let Some(node) = next.filter(|node| passed.insert(*node)) {
            let of_it: Vec<_> = self
                .list
                .approvals()
                .filter(|(_, _, said)| said.node == node)
                .collect();
            next = of_it
                .iter()
                .map(|(_, _, said)| said.admitted_by)
                .find(|by| *by != node);
            line.extend(
                of_it
                    .iter()
                    .filter_map(|(id, _, _)| self.signed(*id).cloned()),
            );
        }
        line
    }
}

#[cfg(test)]
mod tests;
