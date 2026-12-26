//! Whom a node trusts, and what it does as that changes.

use std::collections::BTreeSet;

use snafu::{OptionExt, Snafu, ensure};
use tokio::task::JoinSet;
use tracing::{error, warn};

use super::{Changing, Connection, Inner, Node, streams};
use crate::{
    book::mesh_of_one,
    id::{NodeId, StatementId},
    key::IdentityKey,
    state::{Asker, Change, Happening, StateError},
    statement::{Approval, Confirmation, Content, Departure, Signed},
    transport::Closing,
    trust::{Choices, Decision, EntryState, Review, ReviewError, Standing, Subject},
};

/// Why a change to whom a node trusts was not made.
#[derive(Debug, Snafu)]
pub enum ChangeError {
    #[snafu(display("{source}"), context(false))]
    Review { source: ReviewError },
    #[snafu(display("what it comes to has changed since it was looked at"))]
    Outdated,
    #[snafu(display("there is no distrust entry {entry}"))]
    UnknownEntry { entry: StatementId },
    #[snafu(display("{entry} does not await a decision"))]
    NotPending { entry: StatementId },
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

    /// What would come of distrusting a node, or of confirming an entry against
    /// one, with these choices made. Nothing changes.
    // spec: MSHM#reviewing-a-removal
    pub fn review(&self, subject: Subject, choices: &Choices) -> Result<Review, ReviewError> {
        let changing = self.inner.changing.lock().unwrap();
        let signer = changing.primary().node_id();
        Ok(changing.book.plan(signer, subject, choices)?.review)
    }

    /// Make the change that a review was of, unless `is_expected` finds that it
    /// would come to something else by now. The ID is that of the entry against
    /// the node concerned.
    // spec: MSHM#distrusting-a-node
    // spec: MSHM#confirming-and-dismissing
    pub fn remove(
        &self,
        subject: Subject,
        choices: &Choices,
        asked_by: &Asker,
        is_expected: impl FnOnce(&Review) -> bool,
    ) -> Result<StatementId, ChangeError> {
        let entry = {
            let mut changing = self.inner.changing.lock().unwrap();
            let signer = changing.primary().node_id();
            let plan = changing.book.plan(signer, subject, choices)?;
            ensure!(is_expected(&plan.review), OutdatedSnafu);

            let accept = |entry| Change::Decided {
                entry,
                decision: Decision::Accepted,
            };
            let mut concerned = plan.confirms;
            let mut changes: Vec<_> = concerned.map(accept).into_iter().collect();
            for content in plan.contents {
                let approves = match &content {
                    Content::Approval(said) => Some(Happening::NodeApproved {
                        node: said.node,
                        node_type: said.node_type,
                    }),
                    _ => None,
                };
                let distrusts = matches!(content, Content::Distrust(_));
                let signed = changing.sign(content);
                let id = signed.id();
                changes.push(Change::Statement(signed));
                if distrusts {
                    changes.push(accept(id));
                    concerned.get_or_insert(id);
                }
                changes.extend(approves.map(|what| Change::Happened {
                    what,
                    asked_by: asked_by.clone(),
                }));
            }
            changing.book.judge(changes, None, asked_by)?;
            concerned.expect("a review is of an entry or leads to one")
        };
        self.inner.judged();
        Ok(entry)
    }

    /// Leave an entry against a host unapplied.
    // spec: MSHM#confirming-and-dismissing
    pub fn dismiss(&self, entry: StatementId, asked_by: &Asker) -> Result<(), ChangeError> {
        {
            let book = &mut self.inner.changing.lock().unwrap().book;
            let state = book.assessment().state(entry);
            ensure!(
                state.context(UnknownEntrySnafu { entry })? == EntryState::Pending,
                NotPendingSnafu { entry }
            );
            let held = book
                .list()
                .entry(entry)
                .context(UnknownEntrySnafu { entry })?;
            let what = Happening::EntryDismissed {
                node: held.node,
                entry,
                signer: held.signer,
            };
            let changes = vec![
                Change::Decided {
                    entry,
                    decision: Decision::Dismissed,
                },
                Change::Happened {
                    what,
                    asked_by: asked_by.clone(),
                },
            ];
            book.judge(changes, None, asked_by)?;
        }
        self.inner.judged();
        Ok(())
    }

    /// Leave the mesh for good, for a new mesh of one with a new identity. This
    /// node is of no more use then, and one is to be started again from the
    /// same state.
    // spec: MJN#leaving
    pub async fn leave(
        &self,
        begun: &IdentityKey,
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

        let (mesh, mut changes) = mesh_of_one(begun);
        changes.push(Change::Happened {
            what: Happening::Left {
                mesh,
                previous: Some(self.mesh()),
                node: begun.node_id(),
            },
            asked_by: asked_by.clone(),
        });
        self.inner
            .changing
            .lock()
            .unwrap()
            .book
            .leave(changes, None, asked_by)?;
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
            changing.book.judge(changes, None, asked_by)?;
            changing.identities = kept;
            changing.credentials.retain(|(held, _), _| *held != node);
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
            let changes = vec![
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
            ];
            changing.book.judge(changes, None, asked_by)?;
            changing.identities = identities;
        }
        self.inner.judged();
        Ok(())
    }
}

impl Inner {
    /// Go on from a change to what this node holds of whom to trust.
    pub(super) fn judged(&self) {
        loop {
            let mut changing = self.changing.lock().unwrap();
            let followed: Vec<_> = changing.connections.values().cloned().collect();
            for connection in followed {
                self.follow(&mut changing, &connection);
            }
            let duties = changing.duties();
            if duties.is_empty() {
                break;
            }
            let changes = duties
                .into_iter()
                .map(|content| Change::Statement(changing.sign(content)))
                .collect();
            if let Err(error) = changing.book.judge(changes, None, &Asker::NOBODY) {
                error!("could not sign what this node owes its peers: {error}");
                break;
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
            // spec: MTRU#distrust-entries
            Standing::Distrusted | Standing::Departed => connection.close_as(Closing::Refused),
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
            let mesh = changing.book.mesh();
            let departures: Vec<_> = changing
                .identities
                .iter()
                .filter(|identity| identities.contains(&identity.node_id()))
                .map(|identity| {
                    let node = identity.node_id();
                    let approvals = changing.book.list().approvals_by(node);
                    // What it says of itself is no approval of another.
                    let approvals = approvals
                        .filter(|(_, said)| said.node != node)
                        .map(|(id, _)| id)
                        .collect();
                    let departure = Content::Departure(Departure { approvals });
                    Signed::by(identity, mesh, departure)
                })
                .collect();
            let changes = departures.iter().cloned().map(Change::Statement).collect();
            changing.book.judge(changes, None, &Asker::NOBODY)?;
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
    /// What this node has to sign by itself, now that things stand as they do.
    fn duties(&self) -> Vec<Content> {
        let Some(own_type) = self.own_type() else {
            return Vec::new();
        };
        let assessment = self.book.assessment();
        let list = self.book.list();
        let is_own = |node: &NodeId| self.identity(*node).is_some();

        // spec: MTRU#distrust-entries
        let confirms = assessment
            .states()
            .iter()
            .filter(|(id, state)| {
                own_type.host
                    && **state == EntryState::Applied
                    && list.entry(**id).is_some_and(|entry| {
                        let against = assessment.known_type(entry.node);
                        against.is_some_and(|node_type| node_type.host)
                    })
                    && !list.confirmed_by(**id).any(|node| is_own(&node))
            })
            .map(|(id, _)| Content::Confirmation(Confirmation { entry: *id }));

        // spec: MTRU#approvals
        let own = self.primary().node_id();
        let met: BTreeSet<_> = self
            .connections
            .values()
            .filter(|connection| connection.is_trusted() && !connection.is_closed())
            .map(Connection::peer)
            .collect();
        let approves = met.into_iter().filter_map(|node| {
            let node_type = self.book.standing(node).trusted()?;
            let owed = own_type.may_admit(node_type)
                && !list.approvals_by(own).any(|(_, said)| said.node == node);
            owed.then(|| {
                Content::Approval(Approval {
                    node,
                    node_type,
                    admitted_by: list.admitted_by(node, assessment).unwrap_or(node),
                })
            })
        });
        confirms.chain(approves).collect()
    }
}
