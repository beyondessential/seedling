//! Whom a node trusts, and what it does as that changes.

use std::collections::BTreeSet;

use snafu::{OptionExt, Snafu, ensure};
use tokio::task::JoinSet;
use tracing::warn;

use super::{Changing, Connection, Inner, Node, streams};
use crate::{
    book::{Judging, Proposal},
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
        Ok(changing.book.position().plan(node, choices)?.review)
    }

    /// Remove a node, unless `is_expected` finds that this would come to
    /// something else by now than what its review showed.
    // spec: MSHM#removing-a-node
    pub fn remove(
        &self,
        node: NodeId,
        choices: &Choices,
        asked_by: &Asker,
        is_expected: impl Fn(&Review) -> bool,
    ) -> Result<(), ChangeError> {
        {
            let mut changing = self.inner.changing.lock().unwrap();
            changing.judge(|changing| {
                let plan = changing.book.position().plan(node, choices)?;
                ensure!(is_expected(&plan.review), OutdatedSnafu);
                Ok::<_, ChangeError>(Judging {
                    says: plan.said,
                    asked_by,
                    ..Judging::default()
                })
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
            let mut changing = self.inner.changing.lock().unwrap();
            changing.save_with(|changing| {
                let book = &changing.book;
                let is_pending = book.view().unconfirmed().contains_key(&node)
                    && !book.is_own(node)
                    && !book.is_dismissed(node);
                ensure!(is_pending, NotPendingSnafu { node });
                Ok::<_, ChangeError>((book.dismiss(node, asked_by), ()))
            })?;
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
            let mut changing = self.inner.changing.lock().unwrap();
            changing.save(|changing| changing.book.leave(begun, asked_by))?;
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
            changing.judge(|changing| {
                ensure!(spare(changing), NotSpareSnafu { node });
                let identities = changing.book.identities().iter().copied();
                let kept = identities.filter(|identity| *identity != node);
                Ok::<_, ChangeError>(Judging {
                    changes: vec![
                        Change::Identities(kept.collect()),
                        Change::happened(Happening::IdentityGivenUp { node }, asked_by),
                    ],
                    asked_by,
                    ..Judging::default()
                })
            })?;
            changing.sort_keys()?;
        }
        self.inner.judged();
        Ok(Left { told })
    }

    /// Make another identity the one that this node signs and connects as.
    // spec: MIDN#several-identities
    pub fn make_primary(&self, node: NodeId, asked_by: &Asker) -> Result<(), ChangeError> {
        {
            let mut changing = self.inner.changing.lock().unwrap();
            changing.save_with(|changing| {
                let primary = changing.identity(node).context(NotSpareSnafu { node })?;
                let mut nodes = changing.book.identities().to_vec();
                if nodes[0] == node {
                    return Ok((Proposal::default(), ()));
                }
                let at = nodes.iter().position(|other| *other == node);
                nodes[..=at.context(NotSpareSnafu { node })?].rotate_right(1);
                // A ticket is redeemed at the identity it names, which signs
                // what comes of that only while it is the primary one.
                // spec: MSHM#listing-invites
                let mut changes = changing.book.cancelling(asked_by);
                changes.extend([
                    Change::Identities(nodes),
                    Change::happened(Happening::PrimaryChanged { node }, asked_by),
                ]);
                let judging = Judging {
                    changes,
                    says: changing.said_by_another(node).in_parts(Vec::new()),
                    asked_by,
                    ..Judging::default()
                };
                let judged = changing.book.judge(primary, judging);
                Ok::<_, ChangeError>((judged, ()))
            })?;
            changing.sort_keys()?;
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
        self.close_disallowed();
        self.changed();
        self.retire_ended();
        self.retire_outdated();
    }

    /// Bring a connection in line with how its other end stands now.
    pub(super) fn follow(&self, changing: &mut Changing, connection: &Connection) {
        match changing.book.standing(connection.peer()) {
            Standing::Trusted(peer_type) if connection.is_trusted() => {
                connection.trust(peer_type);
            }
            // spec: MWIR#untrusted-nodes
            Standing::Trusted(peer_type) => match connection.accept_counter(changing) {
                Ok(true) => {
                    connection.trust(peer_type);
                    connection.outdo(changing);
                }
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
        let (mut departures, held, peers) = {
            let mut changing = self.changing.lock().unwrap();
            let book = &changing.book;
            let (mut departures, mut held) = (Vec::new(), Vec::new());
            let leaving = changing.identities.iter();
            for identity in leaving.filter(|leaving| identities.contains(&leaving.node_id())) {
                let node = identity.node_id();
                // It can have been stopped before it was done with this.
                // spec: MWIR#signed-statements
                let before = book.statements().departure_of(node);
                if let Some(before) = before.and_then(|id| book.statement(id)) {
                    held.push(before);
                    continue;
                }
                let known = book.view().known_type(node);
                let departure = Membership::departure(node, known.unwrap_or(NodeType::HOST_SIGNER));
                departures.push(Signed::by(identity, Content::Membership(departure)));
            }
            changing.judge(|_| {
                let changes = departures.iter().cloned().map(Change::Statement);
                Ok::<_, StateError>(Judging {
                    changes: changes.collect(),
                    ..Judging::default()
                })
            })?;
            let connections = changing.connections.values();
            let peers: Vec<_> = connections
                .filter(|connection| connection.is_trusted())
                .cloned()
                .collect();
            (departures, held, peers)
        };
        self.changed();
        let signed_before = self.read(&held)?;
        if signed_before.len() < held.len() {
            return Err(StateError::load("a departure that was saved is gone"));
        }
        departures.extend(signed_before);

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
        let removals = statements.removals_by(self.book.primary());
        let removals = removals.map(|removed| Removal {
            node_type: view.type_of(&removed.removal),
            ..removed.removal
        });
        Membership {
            admits: hosts
                .map(|(host, node_type)| Admission::new(*host, *node_type))
                .collect(),
            removes: statements.copies_of(removals, node),
            ..Membership::default()
        }
    }
}
