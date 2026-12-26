//! What a node has to remember from one run to the next.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use snafu::Snafu;

use crate::{
    id::{InviteId, MeshId, NodeId, StatementId},
    secret::{SecretId, StealthSecret},
    statement::{AnnouncementNumber, Content, LatestSecret, Signed},
    ticket::Token,
    trust::{Decision, NodeType},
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

/// Where the program around a node keeps its state.
///
/// It holds stealth secrets and the tokens of invites, which are to be kept as
/// securely as the identity key.
// spec: MCON#stealth-secrets
pub trait State: Send + Sync + 'static {
    /// Everything saved so far, which is empty only for a node that has never
    /// saved anything. State that is there and can't be read is an error.
    fn load(&self) -> Result<Saved, StateError>;

    /// Save these changes together, so that all of them are still there after a
    /// loss of power by the time this returns. Where that fails, what was there
    /// before must be there still, with none of them.
    // spec: MPRC#mesh-directory-contents
    fn save(&self, changes: &[Change]) -> Result<(), StateError>;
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
        mesh: MeshId,
        previous: MeshId,
        node: NodeId,
        node_type: NodeType,
    },
    Left {
        mesh: MeshId,
        /// Nothing where the state that named it could not be read.
        previous: Option<MeshId>,
        node: NodeId,
    },
    /// Someone approved again a node that would have stopped being trusted.
    NodeApproved {
        node: NodeId,
        node_type: NodeType,
    },
    NodeDistrusted {
        node: NodeId,
        entry: StatementId,
        signer: NodeId,
    },
    EntryUndone {
        node: NodeId,
        entry: StatementId,
        signer: NodeId,
    },
    EntryPending {
        node: NodeId,
        entry: StatementId,
        signer: NodeId,
    },
    EntryDismissed {
        node: NodeId,
        entry: StatementId,
        signer: NodeId,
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

#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The node is no longer in its mesh. Everything it held of that mesh is
    /// forgotten, and only its identities and their counters are kept.
    Cleared,
    /// The mesh the node is in.
    Mesh(MeshId),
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
    /// The announcement to keep for a node, in place of any kept before.
    Announcement(Box<HeldAnnouncement>),
    /// Any other statement, to be kept until it is dropped.
    Statement(Signed),
    Dropped(StatementId),
    Decided {
        entry: StatementId,
        decision: Decision,
    },
    /// A node that trust starts from.
    Root {
        node: NodeId,
        node_type: NodeType,
    },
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
pub struct HeldAnnouncement {
    pub newest: Signed,
    /// The newest that can be acted on, where the newest is limited in a way
    /// not known here.
    // spec: MWIR#unknown-fields
    pub understood: Option<Signed>,
}

/// When a node was last heard from.
// spec: MTRU#nodes-not-heard-from
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    /// By how long this node had been running, or when it first held an
    /// approval of the node where it has never heard from it.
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

/// An invite that this node issued and that is still good.
// spec: MJN#invites
#[derive(Clone, PartialEq, Eq)]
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

/// Everything a node has saved.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub mesh: Option<MeshId>,
    pub identities: Vec<NodeId>,
    pub counters: BTreeMap<NodeId, u64>,
    pub seen: BTreeMap<NodeId, Signed>,
    /// The current secret first, and then the former ones from the latest.
    pub secrets: Vec<HeldSecret>,
    pub retired: BTreeSet<SecretId>,
    pub limited_secrets: Vec<Signed>,
    pub announcements: BTreeMap<NodeId, HeldAnnouncement>,
    /// Every other statement, each with a number that is higher the later it
    /// was held.
    pub statements: BTreeMap<StatementId, (u64, Signed)>,
    held_so_far: u64,
    pub decisions: BTreeMap<StatementId, Decision>,
    pub roots: BTreeMap<NodeId, NodeType>,
    pub heard: BTreeMap<NodeId, Heard>,
    pub ran: RunningTime,
    pub contacts: BTreeMap<NodeId, Contact>,
    pub invites: BTreeMap<InviteId, Invite>,
    pub learned: Vec<LearnedAddress>,
    /// What the program around the node has yet to be told, or to record.
    pub happened: Vec<(Happening, Asker)>,
}

/// The signed statements these hold are left out of debug output throughout,
/// since that of a stealth secret holds the secret itself.
impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cleared => f.write_str("Cleared"),
            Self::Mesh(mesh) => f.debug_tuple("Mesh").field(mesh).finish(),
            Self::Identities(nodes) => f.debug_tuple("Identities").field(nodes).finish(),
            Self::Counter { identity, counter } => f
                .debug_struct("Counter")
                .field("identity", identity)
                .field("counter", counter)
                .finish(),
            Self::Seen(signed) => f.debug_tuple("Seen").field(&signed.statement).finish(),
            Self::Secret(held) => f.debug_tuple("Secret").field(held).finish(),
            Self::Retired(id) => f.debug_tuple("Retired").field(id).finish(),
            Self::LimitedSecrets(kept) => {
                f.debug_tuple("LimitedSecrets").field(&kept.len()).finish()
            }
            Self::Announcement(held) => f
                .debug_tuple("Announcement")
                .field(&held.newest.statement)
                .finish(),
            Self::Statement(signed) => f.debug_tuple("Statement").field(&signed.statement).finish(),
            Self::Dropped(id) => f.debug_tuple("Dropped").field(id).finish(),
            Self::Decided { entry, decision } => f
                .debug_struct("Decided")
                .field("entry", entry)
                .field("decision", decision)
                .finish(),
            Self::Root { node, node_type } => f
                .debug_struct("Root")
                .field("node", node)
                .field("node_type", node_type)
                .finish(),
            Self::Heard { node, heard } => f
                .debug_struct("Heard")
                .field("node", node)
                .field("heard", heard)
                .finish(),
            Self::Ran(ran) => f.debug_tuple("Ran").field(ran).finish(),
            Self::Contact { node, contact } => f
                .debug_struct("Contact")
                .field("node", node)
                .field("contact", contact)
                .finish(),
            Self::Invite(invite) => f.debug_tuple("Invite").field(invite).finish(),
            Self::InviteEnded(id) => f.debug_tuple("InviteEnded").field(id).finish(),
            Self::Learned(learned) => f.debug_tuple("Learned").field(learned).finish(),
            Self::Happened { what, asked_by } => f
                .debug_struct("Happened")
                .field("what", what)
                .field("asked_by", asked_by)
                .finish(),
        }
    }
}

impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invite")
            .field("id", &self.id)
            .field("node_type", &self.node_type)
            .field("expires_at", &self.expires_at)
            .field("held_for", &self.held_for)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Saved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Saved")
            .field("mesh", &self.mesh)
            .field("identities", &self.identities)
            .field("counters", &self.counters)
            .field("secrets", &self.secrets)
            .field("announcements", &self.announcements.keys())
            .field("statements", &self.statements.keys())
            .field("invites", &self.invites)
            .finish_non_exhaustive()
    }
}

impl HeldAnnouncement {
    /// What to keep once `newest` replaces what is held.
    // spec: MWIR#unknown-fields
    pub(crate) fn after(held: Option<Self>, newest: Signed) -> Self {
        let acts = |signed: &Signed| signed.statement.understood().is_some();
        let understood = match acts(&newest) {
            true => None,
            false => held.and_then(|held| {
                held.understood
                    .or_else(|| acts(&held.newest).then_some(held.newest))
            }),
        };
        Self { newest, understood }
    }

    pub(crate) fn number(&self) -> Option<AnnouncementNumber> {
        announcement_number(&self.newest)
    }
}

pub(crate) fn announcement_number(signed: &Signed) -> Option<AnnouncementNumber> {
    match signed.statement.unlimited() {
        Content::Announcement(said) => Some(said.number),
        _ => None,
    }
}

impl Saved {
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
            Change::Mesh(mesh) => self.mesh = Some(mesh),
            Change::Identities(identities) => {
                self.counters.retain(|node, _| identities.contains(node));
                self.identities = identities;
            }
            Change::Counter { identity, counter } => {
                self.counters.insert(identity, counter);
            }
            Change::Seen(signed) => {
                self.seen.insert(signed.statement.signer(), signed);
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
            Change::Announcement(held) => {
                self.announcements
                    .insert(held.newest.statement.signer(), *held);
            }
            Change::Statement(signed) => {
                self.held_so_far += 1;
                self.statements
                    .entry(signed.statement.id())
                    .or_insert((self.held_so_far, signed));
            }
            Change::Dropped(id) => {
                self.statements.remove(&id);
                self.decisions.remove(&id);
            }
            Change::Decided { entry, decision } => {
                self.decisions.insert(entry, decision);
            }
            Change::Root { node, node_type } => {
                self.roots.insert(node, node_type);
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

/// State that lasts as long as the program does.
#[derive(Debug, Default)]
pub struct MemoryState(Mutex<Saved>);

impl MemoryState {
    pub fn new(saved: Saved) -> Self {
        Self(Mutex::new(saved))
    }

    pub fn snapshot(&self) -> Saved {
        self.0.lock().unwrap().clone()
    }
}

impl State for MemoryState {
    fn load(&self) -> Result<Saved, StateError> {
        Ok(self.snapshot())
    }

    fn save(&self, changes: &[Change]) -> Result<(), StateError> {
        let mut saved = self.0.lock().unwrap();
        for change in changes {
            saved.apply(change);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{key::IdentityKey, statement::SecretStatement};

    /// A stealth secret never appears in debug output, however it is wrapped,
    /// and nor does the token of an invite.
    #[test]
    fn saved_state_shows_no_secret() {
        let secret = StealthSecret::from_bytes([0xab; 32]);
        let identity = IdentityKey::from_seed(&[1; 32]);
        let signed = Signed::by(
            &identity,
            MeshId::from_bytes([5; 16]),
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
        let mut saved = Saved::default();
        for change in &changes {
            saved.apply(change);
        }

        for shown in [format!("{changes:?}"), format!("{saved:?}")] {
            assert!(!shown.contains("171, 171"), "{shown}");
            assert!(!shown.contains("abababab"), "{shown}");
        }
        assert!(format!("{saved:?}").contains("StealthSecret(..)"));
    }

    // spec: MJN#leaving
    #[test]
    fn nothing_of_a_mesh_is_left_once_it_is_cleared() {
        let node = NodeId::from_bytes([1; 32]);
        let mut saved = Saved::default();
        for change in [
            Change::Identities(vec![node]),
            Change::Counter {
                identity: node,
                counter: 9,
            },
            Change::Mesh(MeshId::from_bytes([5; 16])),
            Change::Root {
                node,
                node_type: NodeType::HOST_SIGNER,
            },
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
