//! Whom a node trusts, and what it does as that changes.

use std::collections::{BTreeMap, BTreeSet};

use snafu::{OptionExt, Snafu, ensure};
use tokio::task::JoinSet;
use tracing::warn;

use super::{Changing, Connection, Inner, Node, streams};
use crate::{
    book::{Judging, mesh_of_one},
    id::NodeId,
    state::{Asker, Change, Happening, StateError},
    statement::{Admission, Content, Membership, Removal, Signed},
    transport::Closing,
    trust::{Choices, NodeType, Review, ReviewError, Standing},
};

/// Why a change to whom a node trusts was not made.
#[derive(Debug, Snafu)]
pub enum ChangeError {
    #[snafu(display("{source}"), context(false))]
    Review { source: ReviewError },
    #[snafu(display("what it comes to has changed since it was looked at"))]
    Outdated,
    #[snafu(display("no removal of {node} awaits a decision"))]
    NotPending { node: NodeId },
    #[snafu(display("{node} is not an identity of this node that it can do without"))]
    NotSpare { node: NodeId },
    #[snafu(display("only a host signer admits an identity of its own"))]
    NotHostSigner,
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
}

/// What came of leaving a mesh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    /// The peers that are sure to have heard, or nothing where none was to be
    /// told.
    // spec: MSHM#leaving
    pub told: Option<Vec<NodeId>>,
}

impl Node {
    pub fn standing(&self, node: NodeId) -> Standing {
        self.inner.standing(node)
    }

    /// What would come of removing a node with these choices made. Nothing
    /// changes.
    // spec: MSHM#reviewing-a-removal
    pub fn review(&self, node: NodeId, choices: &Choices) -> Result<Review, ReviewError> {
        let changing = self.inner.changing.lock().unwrap();
        Ok(changing.book.plan(node, choices)?.review)
    }

    /// Remove a node, unless `is_expected` finds that this would come to
    /// something else by now than what its review showed.
    // spec: MSHM#removing-a-node
    pub fn remove(
        &self,
        node: NodeId,
        choices: &Choices,
        asked_by: &Asker,
        is_expected: impl FnOnce(&Review) -> bool,
    ) -> Result<(), ChangeError> {
        {
            let mut changing = self.inner.changing.lock().unwrap();
            let plan = changing.book.plan(node, choices)?;
            ensure!(is_expected(&plan.review), OutdatedSnafu);
            changing.judge(Judging {
                says: Some(plan.said),
                asked_by,
                ..Judging::default()
            })?;
        }
        self.inner.judged();
        Ok(())
    }

    /// Go on trusting a host that another has removed, until an operator says
    /// otherwise.
    // spec: MSHM#dismissing-a-removal
    pub fn dismiss(&self, node: NodeId, asked_by: &Asker) -> Result<(), ChangeError> {
        {
            let book = &mut self.inner.changing.lock().unwrap().book;
            let is_pending = book.view().unconfirmed().contains_key(&node)
                && !book.is_own(node)
                && !book.is_dismissed(node);
            ensure!(is_pending, NotPendingSnafu { node });
            book.dismiss(node, asked_by)?;
        }
        self.inner.changed();
        Ok(())
    }

    /// Leave the mesh for good, for a new mesh of one with a new identity. This
    /// node is of no more use then, and one is to be started again from the
    /// same state.
    // spec: MJN#leaving
    pub async fn leave(
        &self,
        begun: NodeId,
        announce: bool,
        asked_by: &Asker,
    ) -> Result<Left, ChangeError> {
        let told = match announce {
            true => {
                let identities = self.identities();
                Some(self.inner.depart(&identities).await?)
            }
            false => None,
        };

        {
            let book = &mut self.inner.changing.lock().unwrap().book;
            let mut changes = mesh_of_one(begun);
            changes.push(Change::Happened {
                what: Happening::Left {
                    node: begun,
                    previous: Some(book.primary()),
                },
                asked_by: asked_by.clone(),
            });
            book.leave(changes, asked_by)?;
        }
        self.inner.transport.close(Closing::Again);
        Ok(Left { told })
    }

    /// Give up an identity other than the primary one, for good. Its key is to
    /// be discarded once this returns.
    // spec: MIDN#several-identities
    pub async fn give_up(
        &self,
        node: NodeId,
        announce: bool,
        asked_by: &Asker,
    ) -> Result<Left, ChangeError> {
        let spare = |changing: &Changing| {
            changing.identity(node).is_some() && changing.primary().node_id() != node
        };
        ensure!(
            spare(&self.inner.changing.lock().unwrap()),
            NotSpareSnafu { node }
        );
        let told = match announce {
            true => Some(self.inner.depart(&[node]).await?),
            // spec: MIDN#shared-identities
            false => None,
        };
        {
            let mut changing = self.inner.changing.lock().unwrap();
            ensure!(spare(&changing), NotSpareSnafu { node });
            let kept: Vec<_> = changing
                .identities
                .iter()
                .filter(|identity| identity.node_id() != node)
                .cloned()
                .collect();
            let changes = vec![
                Change::Identities(kept.iter().map(|identity| identity.node_id()).collect()),
                Change::Happened {
                    what: Happening::IdentityGivenUp { node },
                    asked_by: asked_by.clone(),
                },
            ];
            changing.judge(Judging {
                changes,
                asked_by,
                ..Judging::default()
            })?;
            changing.identities = kept;
            changing.credentials.remove(&node);
        }
        self.inner.judged();
        Ok(Left { told })
    }

    /// Make another identity the one that this node signs and connects as.
    // spec: MIDN#several-identities
    pub fn make_primary(&self, node: NodeId, asked_by: &Asker) -> Result<(), ChangeError> {
        {
            let mut changing = self.inner.changing.lock().unwrap();
            let mut identities = changing.identities.clone();
            let at = identities
                .iter()
                .position(|identity| identity.node_id() == node)
                .context(NotSpareSnafu { node })?;
            if at == 0 {
                return Ok(());
            }
            identities[..=at].rotate_right(1);
            let says = changing.said_by_another(node);
            // A ticket is redeemed at the identity it names, which signs what
            // comes of that only while it is the primary one.
            // spec: MSHM#listing-invites
            let mut changes = changing.book.cancelling(asked_by);
            changes.extend([
                Change::Identities(
                    identities
                        .iter()
                        .map(|identity| identity.node_id())
                        .collect(),
                ),
                Change::Happened {
                    what: Happening::PrimaryChanged { node },
                    asked_by: asked_by.clone(),
                },
            ]);
            let judging = Judging {
                changes,
                says: Some(says),
                asked_by,
                ..Judging::default()
            };
            changing.book.judge(&identities[0], judging)?;
            changing.identities = identities;
        }
        self.inner.judged();
        Ok(())
    }
}

impl Inner {
    /// Go on from a change to what this node holds of whom to trust.
    pub(super) fn judged(&self) {
        {
            let mut changing = self.changing.lock().unwrap();
            let followed: Vec<_> = changing.connections.values().cloned().collect();
            for connection in followed {
                self.follow(&mut changing, &connection);
            }
        }
        self.changed();
        self.retire_outdated();
    }

    /// Bring a connection in line with how its other end stands now.
    pub(super) fn follow(&self, changing: &mut Changing, connection: &Connection) {
        match changing.book.standing(connection.peer()) {
            Standing::Trusted(peer_type) if connection.is_trusted() => {
                connection.trust(peer_type);
            }
            // spec: MWIR#untrusted-nodes
            Standing::Trusted(peer_type) => match connection.accept_counter(&mut changing.book) {
                Ok(true) => connection.trust(peer_type),
                Ok(false) => connection.close_as(Closing::Refused),
                Err(error) => {
                    warn!("could not save the counter of a peer: {error}");
                    connection.close_as(Closing::Refused);
                }
            },
            // spec: MTRU#trusted-nodes
            Standing::Removed | Standing::Departed => connection.close_as(Closing::Refused),
            Standing::Unknown if connection.is_trusted() => connection.close_as(Closing::Refused),
            Standing::Unknown => {}
        }
        if changing.identity(connection.local()).is_none() {
            connection.close_as(Closing::Refused);
        }
    }

    /// Announce that some identities are leaving, and find which peers hear.
    // spec: MTRU#departure
    async fn depart(&self, identities: &[NodeId]) -> Result<Vec<NodeId>, StateError> {
        let (departures, peers) = {
            let mut changing = self.changing.lock().unwrap();
            let departures: Vec<_> = changing
                .identities
                .iter()
                .filter(|identity| identities.contains(&identity.node_id()))
                .map(|identity| {
                    let node = identity.node_id();
                    let known = changing.book.view().known_type(node);
                    let departure =
                        Membership::departure(node, known.unwrap_or(NodeType::HOST_SIGNER));
                    Signed::by(identity, Content::Membership(departure))
                })
                .collect();
            let changes = departures.iter().cloned().map(Change::Statement).collect();
            changing.judge(Judging {
                changes,
                ..Judging::default()
            })?;
            let connections = changing.connections.values();
            let peers: Vec<_> = connections
                .filter(|connection| connection.is_trusted())
                .cloned()
                .collect();
            (departures, peers)
        };
        self.changed();

        let mut telling = JoinSet::new();
        for connection in peers {
            let departures = departures.clone();
            telling.spawn(async move {
                let heard = streams::hand_over(&connection, &departures).await;
                heard.then(|| connection.peer())
            });
        }
        let told: BTreeSet<_> = telling.join_all().await.into_iter().flatten().collect();
        Ok(told.into_iter().collect())
    }
}

impl Changing {
    /// What another identity of this node has to say before it takes the place
    /// of the primary one, for the node to go on trusting the same others.
    // spec: MIDN#several-identities
    fn said_by_another(&self, node: NodeId) -> Membership {
        let view = self.book.view();
        let statements = self.book.statements();
        let already: BTreeSet<_> = statements
            .admissions_by(node)
            .map(|(_, said)| said.node)
            .collect();
        let hosts = view.trusted().iter();
        let hosts = hosts.filter(|(host, node_type)| {
            node_type.host && **host != node && !already.contains(*host)
        });
        let mut removes: BTreeMap<_, Removal> = BTreeMap::new();
        for removed in statements.removals_by(self.book.primary()) {
            let removal = Removal {
                node_type: view.type_of(&removed.removal),
                ..removed.removal
            };
            removes.entry(removal.node).or_insert(removal);
        }
        Membership {
            admits: hosts
                .map(|(host, node_type)| Admission {
                    node: *host,
                    node_type: *node_type,
                    invited_by: None,
                })
                .collect(),
            removes: removes.into_values().collect(),
            ..Membership::default()
        }
    }
}
