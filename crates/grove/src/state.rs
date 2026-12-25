//! What a node has to remember from one run to the next.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Mutex,
};

use snafu::Snafu;

use crate::{
    id::NodeId,
    secret::{SecretId, StealthSecret},
};

#[derive(Debug, Snafu)]
#[snafu(display("the state of the node could not be {action}"))]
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
/// It holds stealth secrets, which are to be kept as securely as the identity
/// key.
// spec: MCON#stealth-secrets
pub trait State: Send + Sync + 'static {
    /// Everything saved so far, which is empty only for a node that has never
    /// saved anything. State that is there and can't be read is an error.
    fn load(&self) -> Result<Saved, StateError>;

    /// Save one change, so that it is still there after a loss of power by the
    /// time this returns. A change that fails must leave what was there before.
    fn save(&self, change: &Change) -> Result<(), StateError>;
}

#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The counter of one of this node's own identities.
    Counter { identity: NodeId, counter: u64 },
    /// The mesh key statement with the highest counter seen from a peer.
    Seen { peer: NodeId, signed: Vec<u8> },
    /// A stealth secret of the mesh, or the statement for one already held.
    Secret(SavedSecret),
    /// A stealth secret of the mesh that is no longer accepted, and is to be
    /// forgotten but for its ID.
    Retired(SecretId),
    /// The statements of stealth secrets that are only to be passed on, in
    /// place of any kept before.
    LimitedSecrets(Vec<Vec<u8>>),
    /// The announcements to keep for a node, in place of any kept before.
    Announcements { node: NodeId, signed: Vec<Vec<u8>> },
}

#[derive(Clone, PartialEq, Eq)]
pub struct SavedSecret {
    pub number: u64,
    pub secret: StealthSecret,
    /// The one a mesh begins with has no statement.
    pub signed: Option<Vec<u8>>,
}

/// Everything a node has saved.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub counters: BTreeMap<NodeId, u64>,
    pub seen: BTreeMap<NodeId, Vec<u8>>,
    pub secrets: Vec<SavedSecret>,
    pub retired: BTreeSet<SecretId>,
    pub limited_secrets: Vec<Vec<u8>>,
    pub announcements: BTreeMap<NodeId, Vec<Vec<u8>>>,
}

/// The signed statements these hold are left out of debug output throughout,
/// since that of a stealth secret holds the secret itself.
impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Counter { identity, counter } => f
                .debug_struct("Counter")
                .field("identity", identity)
                .field("counter", counter)
                .finish(),
            Self::Seen { peer, .. } => f
                .debug_struct("Seen")
                .field("peer", peer)
                .finish_non_exhaustive(),
            Self::Secret(saved) => f.debug_tuple("Secret").field(saved).finish(),
            Self::Retired(id) => f.debug_tuple("Retired").field(id).finish(),
            Self::LimitedSecrets(kept) => f
                .debug_struct("LimitedSecrets")
                .field("kept", &kept.len())
                .finish(),
            Self::Announcements { node, signed } => f
                .debug_struct("Announcements")
                .field("node", node)
                .field("kept", &signed.len())
                .finish(),
        }
    }
}

impl fmt::Debug for SavedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedSecret")
            .field("number", &self.number)
            .field("secret", &self.secret)
            .field("statement", &self.signed.is_some())
            .finish()
    }
}

impl fmt::Debug for Saved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Saved")
            .field("counters", &self.counters)
            .field("seen", &self.seen.keys())
            .field("secrets", &self.secrets)
            .field("retired", &self.retired)
            .field("limited_secrets", &self.limited_secrets.len())
            .field("announcements", &self.announcements.keys())
            .finish()
    }
}

impl Saved {
    pub fn apply(&mut self, change: &Change) {
        match change.clone() {
            Change::Counter { identity, counter } => {
                self.counters.insert(identity, counter);
            }
            Change::Seen { peer, signed } => {
                self.seen.insert(peer, signed);
            }
            Change::Secret(saved) => {
                self.secrets.retain(|other| other.secret != saved.secret);
                self.secrets.push(saved);
            }
            Change::Retired(id) => {
                self.secrets.retain(|held| held.secret.id() != id);
                self.retired.insert(id);
            }
            Change::LimitedSecrets(signed) => self.limited_secrets = signed,
            Change::Announcements { node, signed } => {
                self.announcements.insert(node, signed);
            }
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

    fn save(&self, change: &Change) -> Result<(), StateError> {
        self.0.lock().unwrap().apply(change);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stealth secret never appears in debug output, however it is wrapped.
    #[test]
    fn saved_state_shows_nothing_of_a_secret_statement() {
        let secret = StealthSecret::from_bytes([0xab; 32]);
        let change = Change::Secret(SavedSecret {
            number: 1,
            secret: secret.clone(),
            signed: Some(vec![0xab; 64]),
        });
        let mut saved = Saved::default();
        saved.apply(&change);
        saved.apply(&Change::LimitedSecrets(vec![vec![0xab; 64]]));

        for shown in [format!("{change:?}"), format!("{saved:?}")] {
            assert!(!shown.contains("171, 171"), "{shown}");
            assert!(!shown.contains("abababab"), "{shown}");
        }
        assert!(format!("{saved:?}").contains("StealthSecret(..)"));
    }
}
