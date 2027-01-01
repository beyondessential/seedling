//! What a node has to remember from one run to the next.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use snafu::Snafu;

use crate::{
    id::{InviteId, NodeId, StatementId},
    secret::{SecretId, StealthSecret},
    statement::{AnnouncementNumber, Content, Facts, Invalid, LatestSecret, Reason, Signed},
    ticket::Token,
    trust::NodeType,
};

#[derive(Debug, Snafu)]
#[snafu(display("the state of the node could not be {action}: {source}"))]
pub struct StateError {
    action: &'static str,
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl StateError {
    pub fn load(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            action: "read",
            source: source.into(),
        }
    }

    pub fn save(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self {
            action: "written",
            source: source.into(),
        }
    }
}

/// Why changes were not saved.
#[derive(Debug, Snafu)]
pub enum SaveError {
    /// Another process of the node has saved since the revision that the
    /// changes were worked out from.
    #[snafu(display("another process of the node has saved since"))]
    Outdated,
    #[snafu(display("{source}"), context(false))]
    Failed { source: StateError },
}

impl From<SaveError> for StateError {
    fn from(error: SaveError) -> Self {
        match error {
            SaveError::Outdated => Self::save(error),
            SaveError::Failed { source } => source,
        }
    }
}

/// Which save the state is as of. It differs after each, and is the state's own
/// to number: a node only hands it back.
pub type Revision = u64;

/// What the state can say of what is new since a revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    /// Every change since then has been handed over, and leads to this revision.
    /// It is the same one where nothing is new.
    Upto(Revision),
    /// It can't tell any longer, and everything has to be [loaded](State::load).
    Unknown,
}

/// Where the program around a node keeps its state.
///
/// It holds stealth secrets and the tokens of invites, which are to be kept as
/// securely as the identity key.
///
/// The node does nothing else while it waits for any of these but
/// [`signed`](Self::signed), so they have to be quick. They are called within a
/// Tokio runtime, and block the thread they are on.
///
/// # Several processes
///
/// Several processes can run one node at once, at an address each, over state
/// that they share. Each then has a node of its own, with the same identities.
/// They need no leader, and don't have to know of each other:
///
/// - A node says with each [save](Self::save) which revision it worked the
///   changes out from. Where another process has saved since, this has to refuse
///   it, and the node then reads what is [new](Self::since) and works them out
///   again. That has to hold between saves made at the same instant too.
/// - A node reads what is new only then, once an hour, when a peer refuses its
///   counter, and when it is told to [look again](crate::node::Node::look_again).
///   The program has to see to the last of these soon after another process has
///   saved, since a node goes on trusting whoever another process has removed
///   until it does.
///
/// Where one process alone has the state, every revision can be the same.
// spec: MCON#stealth-secrets
// spec: MIDN#counters
pub trait State: Send + Sync + 'static {
    /// Hand over everything saved so far, as changes that would lead there from
    /// nothing, one at a time so that a node needn't hold all of it at once, and
    /// say which revision that is.
    /// There are none only for a node that has never saved anything. State that
    /// is there and can't be read is an error, whatever was handed over before
    /// it.
    ///
    /// Another version of the node can have saved a statement that this one
    /// disregards, which [`Kind::read`] tells from one that is damaged.
    ///
    /// Identities go ahead of their counters, and statements in the order they
    /// were saved. An announcement with an older one kept beside it is two
    /// changes, of which the second has the first [replaced](Older::Replaced).
    /// What has [happened](Change::Happened) is left out.
    fn load(&self, take: &mut dyn FnMut(Change)) -> Result<Revision, StateError>;

    /// Hand over the changes saved since a revision, in the order they were
    /// saved. As with [`load`](Self::load), an error counts for all of them.
    ///
    /// It may instead say that it can't tell, and has to where it isn't sure of
    /// having every one.
    fn since(&self, revision: Revision, take: &mut dyn FnMut(Change)) -> Result<Since, StateError>;

    /// Read these statements, and give each in the place of what asked for it.
    /// There is nothing in the place of one that isn't kept any longer, and any
    /// other that can't be given is an error. The node doesn't wait for this to
    /// do anything else.
    fn signed(&self, wanted: &[Wanted]) -> Result<Vec<Option<Signed>>, StateError>;

    /// Save these changes together, so that all of them are still there after a
    /// loss of power by the time this returns, and say which revision they lead
    /// to. Where that fails, what was there before must be there still, with
    /// none of them.
    ///
    /// They were worked out from the state as of `after`, and are to be refused
    /// as [outdated](SaveError::Outdated) where that isn't the latest. Nothing
    /// there means to save them whatever was there before.
    // spec: MPRC#mesh-directory-contents
    fn save(&self, changes: &[Change], after: Option<Revision>) -> Result<Revision, SaveError>;
}

/// Whoever asked a node for a change, written as the program around the node
/// likes. The node only hands it back with what the change led to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker(pub Option<Arc<str>>);

impl Asker {
    /// For what no person asked for.
    pub const NOBODY: Self = Self(None);
}

/// Something that people, or the program around a node, are to be told of.
///
/// It is saved along with the change that it tells of, so that neither is ever
/// there without the other.
// spec: MPRC#reports
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Happening {
    InviteIssued {
        invite: InviteId,
        node_type: NodeType,
        expires_at: SystemTime,
    },
    InviteCancelled {
        invite: InviteId,
    },
    NodeAdmitted {
        node: NodeId,
        node_type: NodeType,
        /// The invite it came by, where it wasn't one of this node's own
        /// identities.
        invite: Option<InviteId>,
    },
    Joined {
        /// The node that issued the ticket.
        node: NodeId,
        /// What it admitted this one as.
        node_type: NodeType,
    },
    Left {
        /// The identity the node has from now on.
        node: NodeId,
        /// Nothing where the state that named it could not be read.
        previous: Option<NodeId>,
    },
    NodeRemoved {
        node: NodeId,
        signer: NodeId,
        reason: Option<Reason>,
    },
    /// A device is trusted again, now that nothing by the signer that removed
    /// it counts any longer.
    RemovalUndone {
        node: NodeId,
        signer: NodeId,
    },
    RemovalPending {
        node: NodeId,
        signer: NodeId,
        reason: Option<Reason>,
    },
    RemovalDismissed {
        node: NodeId,
    },
    SecretRotated,
    FormerSecretsEnded {
        count: usize,
    },
    PrimaryChanged {
        node: NodeId,
    },
    IdentityGivenUp {
        node: NodeId,
    },
}

/// How long a node has been running, over all its runs.
///
/// Ages are measured by this and never by a clock, which could be moved by
/// years.
// spec: MTRU#nodes-not-heard-from
pub type RunningTime = Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The node is no longer in its mesh. Everything it held of that mesh is
    /// forgotten, and only its identities and their counters are kept.
    Cleared,
    /// Every identity the node has, the primary one first. The counters of any
    /// other are forgotten.
    Identities(Vec<NodeId>),
    /// The counter of one of this node's own identities.
    Counter {
        identity: NodeId,
        counter: u64,
    },
    /// The mesh key statement with the highest counter seen from a peer, which
    /// is its signer.
    Seen(Signed),
    /// A stealth secret of the mesh, or the statement for one already held.
    Secret(HeldSecret),
    /// A stealth secret of the mesh that is no longer accepted, and is to be
    /// forgotten but for its ID.
    Retired(SecretId),
    /// The statements of stealth secrets that are only to be passed on, in
    /// place of any kept before.
    LimitedSecrets(Vec<Signed>),
    /// The newest announcement by its signer, in place of the newest before,
    /// and which older one is still kept beside it.
    Announcement {
        signed: Signed,
        older: Older,
    },
    /// Any other statement, to be kept until it is dropped.
    Statement(Signed),
    Dropped(StatementId),
    /// An operator would not have this host removed, whoever else removes it.
    // spec: MSHM#dismissing-a-removal
    Dismissed(NodeId),
    /// When a node was last heard from, or first heard of.
    Heard {
        node: NodeId,
        heard: Heard,
    },
    Ran(RunningTime),
    /// How a node was last reached.
    Contact {
        node: NodeId,
        contact: Contact,
    },
    /// An invite this node issued, in place of what was saved of it before.
    Invite(Invite),
    /// An invite that is used, cancelled or expired.
    InviteEnded(InviteId),
    /// Every address that others see this node at, in place of any before.
    Learned(Vec<LearnedAddress>),
    Happened {
        what: Happening,
        asked_by: Asker,
    },
}

impl Change {
    pub(crate) fn happened(what: Happening, asked_by: &Asker) -> Self {
        let asked_by = asked_by.clone();
        Self::Happened { what, asked_by }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldSecret {
    pub number: u64,
    pub secret: StealthSecret,
    /// The one a mesh begins with has no statement.
    pub signed: Option<Signed>,
}

impl HeldSecret {
    pub(crate) fn latest(&self) -> LatestSecret {
        LatestSecret {
            number: self.number,
            id: self.secret.id(),
        }
    }
}

/// What is kept of what a node announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldAnnouncement<S = Signed> {
    pub newest: S,
    /// The newest that can be acted on, where the newest is limited in a way
    /// not known here.
    // spec: MWIR#unknown-fields
    pub understood: Option<S>,
}

/// Which older announcement is kept beside a node's newest, for having been the
/// last that could be acted on.
// spec: MWIR#unknown-fields
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Older {
    None,
    /// The one that was the newest until now.
    Replaced,
    /// The one that was kept beside that already, where there was one.
    Kept,
}

/// Where a statement was saved, which is with others of its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// As what was last [seen](Change::Seen) of its signer.
    MeshKey,
    /// As its signer's newest [announcement](Change::Announcement).
    Announcement,
    /// Among [the rest](Change::Statement), or with a stealth secret.
    Other,
}

/// What a statement that was saved comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadBack {
    Good(Signed),
    /// It is as it was written, and this version disregards it. It is to be left
    /// out, and kept for a version that can read it.
    Disregarded {
        id: StatementId,
        signer: NodeId,
        why: Invalid,
    },
}

impl Kind {
    /// Decode a statement that was saved as this, which is an error for one that
    /// this version disregards.
    pub fn decode(self, encoded: &[u8]) -> Result<Signed, Invalid> {
        match self {
            Self::MeshKey => Signed::decode_seen(encoded),
            Self::Announcement | Self::Other => Signed::decode(encoded),
        }
    }

    /// Read a statement that this version or another has saved as this. It is an
    /// error for one that can have been damaged since, or that one of the node's
    /// `own` identities signed, since nothing that a node says itself is ever to
    /// be disregarded.
    ///
    /// Only the signature tells whether a mesh key statement or an announcement is
    /// damaged. The state has to find that for itself of any other, as it does
    /// where it keeps them encrypted.
    // spec: MPRC#unreadable-state
    pub fn read(self, encoded: &[u8], own: &[NodeId]) -> Result<ReadBack, Invalid> {
        let why = match self.decode(encoded) {
            Ok(signed) => return Ok(ReadBack::Good(signed)),
            Err(why) => why,
        };
        let is_intact = match why {
            Invalid::Encoding => false,
            // The signature was found to be good before this was. No version could
            // have saved a mesh key statement whose counter it can't read.
            Invalid::Field => matches!(self, Self::Announcement | Self::Other),
            // No node with such a key can connect to this version, so there is no
            // lower counter for it to present.
            // spec: MIDN#counters
            Invalid::Algorithm => matches!(self, Self::MeshKey | Self::Other),
            Invalid::WrongKey | Invalid::Signature | Invalid::Limited | Invalid::OtherAlgorithm => {
                matches!(self, Self::Other)
            }
        };
        match Signed::named_in(encoded) {
            Some((id, signer)) if is_intact && !own.contains(&signer) => {
                Ok(ReadBack::Disregarded { id, signer, why })
            }
            _ => Err(why),
        }
    }
}

/// A statement for a node to read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub id: StatementId,
    pub signer: NodeId,
    pub kind: Kind,
}

impl From<&Facts> for Wanted {
    fn from(facts: &Facts) -> Self {
        Self {
            id: facts.id(),
            signer: facts.signer(),
            kind: match facts.regardless_of_limits() {
                Content::MeshKey(_) | Content::UnreadMeshKey(_) => Kind::MeshKey,
                Content::Announcement(_) | Content::UnreadAnnouncement(_) => Kind::Announcement,
                _ => Kind::Other,
            },
        }
    }
}

/// What can be kept of a statement: the whole of it, or no more than what it
/// comes to.
pub trait Kept: Clone {
    fn of(signed: &Signed) -> Self;
    fn facts(&self) -> &Facts;
}

impl Kept for Signed {
    fn of(signed: &Signed) -> Self {
        signed.clone()
    }

    fn facts(&self) -> &Facts {
        &self.statement
    }
}

impl Kept for Arc<Facts> {
    fn of(signed: &Signed) -> Self {
        signed.statement.facts().clone()
    }

    fn facts(&self) -> &Facts {
        self
    }
}

/// When a node was last heard from.
// spec: MTRU#nodes-not-heard-from
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    /// By how long this node had been running, or when it first held an
    /// admission of the node where it has never heard from it.
    pub at: RunningTime,
    /// The time by the clock, for people to read. Nothing where the node has
    /// never been heard from.
    pub clock: Option<SystemTime>,
}

/// How a node was last reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    /// The latest first.
    // spec: MCON#finding-peers
    pub addresses: Vec<ReachedAddress>,
    /// When a connection was last open.
    pub last_connected: Option<SystemTime>,
    /// Whether the last connection was closed for being out of use, and the
    /// node has not been out of reach since.
    // spec: MCON#open-connections
    pub idle: bool,
}

/// How many addresses to remember having reached a node at.
const MAX_REACHED: usize = 8;

impl Contact {
    /// This, with the node having been reached at one more address.
    pub(crate) fn and_at(mut self, reached: ReachedAddress) -> Self {
        self.addresses
            .retain(|other| other.address != reached.address);
        self.addresses.insert(0, reached);
        self.addresses.truncate(MAX_REACHED);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReachedAddress {
    pub address: SocketAddr,
    /// Whether it was on one of this node's local networks.
    // spec: MCON#beacons
    pub local: bool,
}

/// An invite that this node issued and that is still good. Its secrets keep
/// themselves out of debug output, as the type of any other here has to.
// spec: MJN#invites
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub id: InviteId,
    pub token: Token,
    pub secret: StealthSecret,
    pub node_type: NodeType,
    pub issued_at: SystemTime,
    pub expires_at: SystemTime,
    /// The node that is part way through joining with it.
    pub held_for: Option<NodeId>,
}

/// An address that other nodes see this one at.
// spec: MCON#learned-addresses
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LearnedAddress {
    pub address: SocketAddr,
    pub at: RunningTime,
    pub clock: SystemTime,
}

/// Everything a node has saved, with statements kept as `S`. Those of stealth
/// secrets are few, and kept whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved<S = Signed> {
    pub identities: Vec<NodeId>,
    pub counters: BTreeMap<NodeId, u64>,
    pub seen: BTreeMap<NodeId, S>,
    /// The current secret first, and then the former ones from the latest.
    pub secrets: Vec<HeldSecret>,
    pub retired: BTreeSet<SecretId>,
    pub limited_secrets: Vec<Signed>,
    pub announcements: BTreeMap<NodeId, HeldAnnouncement<S>>,
    /// Every other statement, each with a number that is higher the later it
    /// was held.
    pub statements: BTreeMap<StatementId, (u64, S)>,
    held_so_far: u64,
    pub dismissed: BTreeSet<NodeId>,
    pub heard: BTreeMap<NodeId, Heard>,
    pub ran: RunningTime,
    pub contacts: BTreeMap<NodeId, Contact>,
    pub invites: BTreeMap<InviteId, Invite>,
    pub learned: Vec<LearnedAddress>,
    /// What the program around the node has yet to be told, or to record.
    pub happened: Vec<(Happening, Asker)>,
}

impl<S> Default for Saved<S> {
    fn default() -> Self {
        Self {
            identities: Default::default(),
            counters: Default::default(),
            seen: Default::default(),
            secrets: Default::default(),
            retired: Default::default(),
            limited_secrets: Default::default(),
            announcements: Default::default(),
            statements: Default::default(),
            held_so_far: Default::default(),
            dismissed: Default::default(),
            heard: Default::default(),
            ran: Default::default(),
            contacts: Default::default(),
            invites: Default::default(),
            learned: Default::default(),
            happened: Default::default(),
        }
    }
}

impl Older {
    /// Which to keep once `newest` takes the place of what is held.
    // spec: MWIR#unknown-fields
    pub(crate) fn beside(newest: &Facts, held: Option<&HeldAnnouncement<impl Kept>>) -> Self {
        let acts = |facts: &Facts| facts.understood().is_some();
        match held {
            Some(held) if !acts(newest) => match held.understood {
                Some(_) => Self::Kept,
                None if acts(held.newest.facts()) => Self::Replaced,
                None => Self::None,
            },
            _ => Self::None,
        }
    }
}

impl<S: Kept> HeldAnnouncement<S> {
    /// What is held once `newest` has taken its place.
    pub(crate) fn after(held: Option<Self>, newest: S, older: Older) -> Self {
        let understood = held.and_then(|held| match older {
            Older::None => None,
            Older::Replaced => Some(held.newest),
            Older::Kept => held.understood,
        });
        Self { newest, understood }
    }

    pub(crate) fn number(&self) -> Option<AnnouncementNumber> {
        self.newest.facts().announcement_number()
    }
}

impl<S: Kept> Saved<S> {
    pub fn load(state: &dyn State) -> Result<Self, StateError> {
        let mut saved = Self::default();
        state.load(&mut |change| saved.apply(&change))?;
        Ok(saved)
    }

    pub fn apply(&mut self, change: &Change) {
        match change.clone() {
            Change::Cleared => {
                *self = Self {
                    identities: std::mem::take(&mut self.identities),
                    counters: std::mem::take(&mut self.counters),
                    ran: self.ran,
                    happened: std::mem::take(&mut self.happened),
                    ..Self::default()
                };
            }
            Change::Identities(identities) => {
                self.counters.retain(|node, _| identities.contains(node));
                self.identities = identities;
            }
            Change::Counter { identity, counter } => {
                self.counters.insert(identity, counter);
            }
            Change::Seen(signed) => {
                self.seen.insert(signed.statement.signer(), S::of(&signed));
            }
            Change::Secret(held) => {
                self.secrets.retain(|other| other.secret != held.secret);
                self.secrets.push(held);
                // spec: MCON#rotation
                self.secrets.sort_by_cached_key(|held| {
                    (std::cmp::Reverse(held.number), held.secret.clone())
                });
            }
            Change::Retired(id) => {
                self.secrets.retain(|held| held.secret.id() != id);
                self.retired.insert(id);
            }
            Change::LimitedSecrets(signed) => self.limited_secrets = signed,
            Change::Announcement { signed, older } => {
                let node = signed.statement.signer();
                let before = self.announcements.remove(&node);
                let held = HeldAnnouncement::after(before, S::of(&signed), older);
                self.announcements.insert(node, held);
            }
            Change::Statement(signed) => {
                self.held_so_far += 1;
                self.statements
                    .entry(signed.statement.id())
                    .or_insert((self.held_so_far, S::of(&signed)));
            }
            Change::Dropped(id) => {
                self.statements.remove(&id);
            }
            Change::Dismissed(node) => {
                self.dismissed.insert(node);
            }
            Change::Heard { node, heard } => {
                self.heard.insert(node, heard);
            }
            Change::Ran(ran) => self.ran = ran,
            Change::Contact { node, contact } => {
                self.contacts.insert(node, contact);
            }
            Change::Invite(invite) => {
                self.invites.insert(invite.id, invite);
            }
            Change::InviteEnded(id) => {
                self.invites.remove(&id);
            }
            Change::Learned(learned) => self.learned = learned,
            Change::Happened { what, asked_by } => self.happened.push((what, asked_by)),
        }
    }
}

impl Saved {
    /// What would lead here from nothing, less what has happened.
    fn changes(&self) -> Vec<Change> {
        if *self == Self::default() {
            return Vec::new();
        }
        let mut changes = vec![
            Change::Ran(self.ran),
            Change::Identities(self.identities.clone()),
            Change::LimitedSecrets(self.limited_secrets.clone()),
            Change::Learned(self.learned.clone()),
        ];
        changes.extend(self.counters.iter().map(|(identity, counter)| {
            let (identity, counter) = (*identity, *counter);
            Change::Counter { identity, counter }
        }));
        changes.extend(self.seen.values().cloned().map(Change::Seen));
        changes.extend(self.secrets.iter().cloned().map(Change::Secret));
        changes.extend(self.retired.iter().copied().map(Change::Retired));
        for HeldAnnouncement { newest, understood } in self.announcements.values() {
            let mut older = Older::None;
            if let Some(understood) = understood {
                let signed = understood.clone();
                changes.push(Change::Announcement { signed, older });
                older = Older::Replaced;
            }
            let signed = newest.clone();
            changes.push(Change::Announcement { signed, older });
        }
        let mut statements: Vec<_> = self.statements.values().collect();
        statements.sort_by_key(|(number, _)| *number);
        let statements = statements.into_iter().map(|(_, signed)| signed);
        changes.extend(statements.cloned().map(Change::Statement));
        changes.extend(self.dismissed.iter().copied().map(Change::Dismissed));
        changes.extend(self.heard.iter().map(|(node, heard)| {
            let (node, heard) = (*node, *heard);
            Change::Heard { node, heard }
        }));
        changes.extend(self.contacts.iter().map(|(node, contact)| {
            let (node, contact) = (*node, contact.clone());
            Change::Contact { node, contact }
        }));
        changes.extend(self.invites.values().cloned().map(Change::Invite));
        changes
    }

    fn signed(&self, wanted: &Wanted) -> Option<Signed> {
        let kept = match wanted.kind {
            Kind::MeshKey => self.seen.get(&wanted.signer),
            Kind::Announcement => {
                let held = self.announcements.get(&wanted.signer);
                held.map(|held| &held.newest)
            }
            Kind::Other => self.statements.get(&wanted.id).map(|(_, signed)| signed),
        };
        kept.filter(|signed| signed.id() == wanted.id).cloned()
    }
}

/// How many of the latest saves [`MemoryState`] can say the changes of.
const KEPT: usize = 256;

/// State that lasts as long as the program does, and that several nodes can
/// share.
#[derive(Debug, Default)]
pub struct MemoryState(Mutex<InMemory>);

#[derive(Debug, Default)]
struct InMemory {
    saved: Saved,
    revision: Revision,
    /// What each of the latest saves changed, up to the revision there is now.
    latest: VecDeque<Vec<Change>>,
}

impl MemoryState {
    pub fn new(saved: Saved) -> Self {
        Self(Mutex::new(InMemory {
            saved,
            ..InMemory::default()
        }))
    }

    pub fn snapshot(&self) -> Saved {
        self.0.lock().unwrap().saved.clone()
    }
}

impl State for MemoryState {
    fn load(&self, take: &mut dyn FnMut(Change)) -> Result<Revision, StateError> {
        let (saved, revision) = {
            let memory = self.0.lock().unwrap();
            (memory.saved.clone(), memory.revision)
        };
        saved.changes().into_iter().for_each(take);
        Ok(revision)
    }

    fn since(&self, revision: Revision, take: &mut dyn FnMut(Change)) -> Result<Since, StateError> {
        let (new, now) = {
            let memory = self.0.lock().unwrap();
            let kept = memory.latest.len();
            let first = (memory.revision.checked_sub(revision))
                .and_then(|behind| usize::try_from(behind).ok())
                .and_then(|behind| kept.checked_sub(behind));
            let Some(first) = first else {
                return Ok(Since::Unknown);
            };
            let new = memory.latest.range(first..).flatten().cloned();
            (new.collect::<Vec<_>>(), memory.revision)
        };
        new.into_iter().for_each(take);
        Ok(Since::Upto(now))
    }

    fn signed(&self, wanted: &[Wanted]) -> Result<Vec<Option<Signed>>, StateError> {
        let saved = &self.0.lock().unwrap().saved;
        Ok(wanted.iter().map(|wanted| saved.signed(wanted)).collect())
    }

    fn save(&self, changes: &[Change], after: Option<Revision>) -> Result<Revision, SaveError> {
        let memory = &mut *self.0.lock().unwrap();
        if after.is_some_and(|after| after != memory.revision) {
            return Err(SaveError::Outdated);
        }
        for change in changes {
            memory.saved.apply(change);
        }
        let mut kept = changes.to_vec();
        kept.retain(|change| !matches!(change, Change::Happened { .. }));
        memory.latest.push_back(kept);
        if memory.latest.len() > KEPT {
            memory.latest.pop_front();
        }
        memory.revision += 1;
        Ok(memory.revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cbor,
        key::IdentityKey,
        statement::{SecretEnding, SecretStatement, encode_passed, sign_body},
    };

    /// A stealth secret never appears in debug output, however it is wrapped,
    /// and nor does the token of an invite.
    #[test]
    fn saved_state_shows_no_secret() {
        let secret = StealthSecret::from_bytes([0xab; 32]);
        let identity = IdentityKey::from_seed(&[1; 32]);
        let signed = Signed::by(
            &identity,
            Content::Secret(SecretStatement {
                number: 1,
                secret: secret.clone(),
            }),
        );
        let changes = [
            Change::Secret(HeldSecret {
                number: 1,
                secret: secret.clone(),
                signed: Some(signed.clone()),
            }),
            Change::LimitedSecrets(vec![signed.clone()]),
            Change::Statement(signed),
            Change::Invite(Invite {
                id: InviteId::from_bytes([1; 16]),
                token: Token::from_bytes([0xab; 32]),
                secret,
                node_type: NodeType::HOST_SIGNER,
                issued_at: SystemTime::UNIX_EPOCH,
                expires_at: SystemTime::UNIX_EPOCH,
                held_for: None,
            }),
        ];
        let mut saved: Saved = Saved::default();
        for change in &changes {
            saved.apply(change);
        }

        for shown in [format!("{changes:?}"), format!("{saved:?}")] {
            assert!(!shown.contains("171, 171"), "{shown}");
            assert!(!shown.contains("abababab"), "{shown}");
        }
        assert!(format!("{saved:?}").contains("StealthSecret(..)"));
    }

    // spec: MWIR#unknown-fields
    #[test]
    fn state_is_handed_over_as_changes_that_lead_back_to_it() {
        let identity = IdentityKey::from_seed(&[1; 32]);
        let node = identity.node_id();
        let signed = |number| {
            let secret = StealthSecret::from_bytes([number; 32]);
            let number = number.into();
            Signed::by(
                &identity,
                Content::Secret(SecretStatement { number, secret }),
            )
        };
        let announced = |signed: &Signed, older| Change::Announcement {
            signed: signed.clone(),
            older,
        };
        let state = MemoryState::default();
        state.load(&mut |change| panic!("{change:?}")).unwrap();
        let [third, fifth] = [3, 5].map(signed);
        let changes = [
            Change::Identities(vec![node]),
            Change::Counter {
                identity: node,
                counter: 9,
            },
            Change::Seen(signed(1)),
            Change::Secret(HeldSecret {
                number: 7,
                secret: StealthSecret::from_bytes([7; 32]),
                signed: None,
            }),
            Change::Retired(SecretId::from_bytes([2; 16])),
            Change::LimitedSecrets(vec![signed(2)]),
            announced(&third, Older::None),
            announced(&signed(4), Older::Replaced),
            announced(&fifth, Older::Kept),
            Change::Statement(signed(7)),
            Change::Statement(signed(6)),
            Change::Dismissed(node),
            Change::Ran(Duration::from_secs(3)),
        ];
        for change in changes {
            state.save(&[change], None).unwrap();
            assert_eq!(Saved::load(&state).unwrap(), state.snapshot());
        }
        let held = &state.snapshot().announcements[&node];
        assert_eq!(held.newest.id(), fifth.id());
        assert_eq!(held.understood.as_ref().unwrap().id(), third.id());
    }

    // spec: MPRC#unreadable-state
    #[test]
    fn what_this_version_disregards_is_told_from_what_is_damaged() {
        let signer = IdentityKey::from_seed(&[1; 32]);
        let node = signer.node_id();
        let kept = |kind: u8| {
            let body = cbor::encode(|out| {
                out.map(2)?.u8(1)?.u8(kind)?;
                out.u8(3)?.bytes(node.as_bytes()).map(drop)
            });
            encode_passed(Some(signer.public().encoded()), &sign_body(&signer, &body))
        };
        let all = [Kind::MeshKey, Kind::Announcement, Kind::Other];
        let disregarded = |encoded: &[u8], why| {
            all.map(|kind| match kind.read(encoded, &[]) {
                Ok(read) => {
                    let (id, signer) = Signed::named_in(encoded).unwrap();
                    assert_eq!(read, ReadBack::Disregarded { id, signer, why });
                    assert_eq!(kind.read(encoded, &[signer]), Err(why), "it is its own");
                    true
                }
                Err(error) => {
                    assert_eq!(error, why);
                    false
                }
            })
        };
        // Each lacks all that its kind requires.
        for kind in 1..=5 {
            let read = disregarded(&kept(kind), Invalid::Field);
            assert_eq!(read, [false, true, true]);
        }
        let mut spoilt = kept(3);
        *spoilt.last_mut().unwrap() ^= 1;
        let read = disregarded(&spoilt, Invalid::Signature);
        assert_eq!(read, [false, false, true]);
        let cut = &spoilt[..spoilt.len() - 1];
        assert_eq!(disregarded(cut, Invalid::Encoding), [false; 3]);

        let good = Signed::by(
            &signer,
            Content::SecretEnding(SecretEnding { secrets: vec![] }),
        );
        let read = Kind::Other.read(&good.encode(), &[node]);
        assert_eq!(read, Ok(ReadBack::Good(good)));
    }

    // spec: MIDN#counters
    #[test]
    fn a_save_is_refused_where_another_came_first() {
        let state = MemoryState::default();
        let dismissed = |byte| Change::Dismissed(NodeId::from_bytes([byte; 32]));
        let new_since = |revision| {
            let mut new = Vec::new();
            let since = state.since(revision, &mut |change| new.push(change));
            (since.unwrap(), new)
        };
        let begun = state.load(&mut |_| {}).unwrap();
        let first = state.save(&[dismissed(1)], Some(begun)).unwrap();
        let refused = state.save(&[dismissed(2)], Some(begun));
        assert!(matches!(refused, Err(SaveError::Outdated)));
        assert_eq!(state.snapshot().dismissed.len(), 1);
        assert_eq!(new_since(begun), (Since::Upto(first), vec![dismissed(1)]));
        assert_eq!(new_since(first), (Since::Upto(first), vec![]));

        let latest = (0..KEPT).fold(first, |after, _| {
            state.save(&[dismissed(3)], Some(after)).unwrap()
        });
        assert_eq!(new_since(first).1.len(), KEPT);
        assert_eq!(new_since(begun), (Since::Unknown, vec![]));
        assert_eq!(new_since(latest + 1), (Since::Unknown, vec![]));
    }

    // spec: MJN#leaving
    #[test]
    fn nothing_of_a_mesh_is_left_once_it_is_cleared() {
        let node = NodeId::from_bytes([1; 32]);
        let mut saved: Saved = Saved::default();
        for change in [
            Change::Identities(vec![node]),
            Change::Counter {
                identity: node,
                counter: 9,
            },
            Change::Dismissed(NodeId::from_bytes([3; 32])),
            Change::Retired(SecretId::from_bytes([2; 16])),
            Change::Cleared,
        ] {
            saved.apply(&change);
        }
        assert_eq!(
            saved,
            Saved {
                identities: vec![node],
                counters: BTreeMap::from([(node, 9)]),
                ..Saved::default()
            }
        );
    }
}
