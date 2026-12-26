use std::collections::{BTreeMap, BTreeSet};

use snafu::{OptionExt, Snafu, ensure};

use super::list::{Assessment, Decision, EntryState, Standpoint, TrustList};
use crate::{
    id::{MeshId, NodeId, StatementId},
    statement::{self, Approval, Content, DistrustEntry},
};

/// What a review is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    /// Distrusting a node.
    Node(NodeId),
    /// Confirming an entry that another signer made.
    Entry(StatementId),
}

/// What whoever asks for a removal chooses about what follows from it.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// The entries that are not to stay in force.
    pub undo: BTreeSet<StatementId>,
    /// The nodes whose approval by the node concerned goes on counting.
    pub keep: BTreeSet<NodeId>,
    pub approve: BTreeSet<NodeId>,
    pub also_distrust: BTreeSet<NodeId>,
}

/// What follows from a removal with some choices made.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub node: NodeId,
    pub let_in: Vec<LetIn>,
    pub entries: Vec<EntryOutcome>,
}

/// What becomes of a node that the node concerned let in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LetIn {
    pub node: NodeId,
    pub trusted_after: bool,
    /// The signers whose approvals would keep it trusted.
    pub through: Vec<NodeId>,
    pub kept: bool,
    pub may_keep: bool,
    pub may_approve: bool,
}

/// What becomes of an entry by a node being distrusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryOutcome {
    pub entry: StatementId,
    pub node: NodeId,
    pub signer: NodeId,
    pub in_force_now: bool,
    pub in_force_after: bool,
}

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(visibility(pub(crate)))]
pub enum ReviewError {
    #[snafu(display("{node} is not a node this one knows of"))]
    UnknownNode { node: NodeId },
    #[snafu(display("there is no distrust entry {entry}"))]
    UnknownEntry { entry: StatementId },
    #[snafu(display("{node} is one of this node's own identities"))]
    Itself { node: NodeId },
    #[snafu(display("a node of this one's type may not distrust {node}"))]
    MayNotDistrust { node: NodeId },
    #[snafu(display("{entry} does not await a decision"))]
    NotAwaiting { entry: StatementId },
    #[snafu(display("the review holds no entry {entry} to undo"))]
    NotAnEntry { entry: StatementId },
    #[snafu(display("another entry keeps {entry} in force, so it cannot be undone"))]
    KeptInForce { entry: StatementId },
    #[snafu(display("the review holds no node {node} to {choice}"))]
    NotLetIn { node: NodeId, choice: &'static str },
    #[snafu(display("the signer of the entry chose which approvals it keeps"))]
    NotOursToKeep,
    #[snafu(display("there is no approval of {node} for the entry to keep"))]
    NothingToKeep { node: NodeId },
    #[snafu(display("{node} cannot be approved again"))]
    MayNotApprove { node: NodeId },
    #[snafu(display("only one of keep, approve and distrust can be chosen for {node}"))]
    ChosenTwice { node: NodeId },
}

/// A review, with the statements that would bring about what it shows.
#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) review: Review,
    /// What the node has to sign, the entry against the node concerned first
    /// where it is one of them.
    pub(crate) contents: Vec<Content>,
    /// The entry of another signer that the operator is confirming.
    pub(crate) confirms: Option<StatementId>,
}

/// What a plan is made from.
pub(crate) struct Position<'a> {
    pub(crate) list: &'a TrustList,
    pub(crate) standpoint: &'a Standpoint,
    pub(crate) dormant: &'a BTreeSet<NodeId>,
    pub(crate) now: &'a Assessment,
    pub(crate) mesh: MeshId,
    /// The identity that signs.
    pub(crate) signer: NodeId,
}

impl Position<'_> {
    /// Work out what a removal comes to. Making the change signs exactly what
    /// this returns, so it can't come to anything else.
    // spec: MSHM#reviewing-a-removal
    pub(crate) fn plan(&self, subject: Subject, choices: &Choices) -> Result<Plan, ReviewError> {
        let Self { list, now, .. } = *self;
        let (node, confirms) = match subject {
            Subject::Node(node) => (node, None),
            Subject::Entry(entry) => {
                // spec: MSHM#confirming-and-dismissing
                match now.state(entry).context(UnknownEntrySnafu { entry })? {
                    EntryState::Pending | EntryState::Dismissed => {}
                    EntryState::Applied | EntryState::AgainstSelf | EntryState::Disregarded => {
                        return NotAwaitingSnafu { entry }.fail();
                    }
                }
                let held = list.entry(entry).context(UnknownEntrySnafu { entry })?;
                (held.node, Some(entry))
            }
        };
        self.may_distrust(node)?;

        let mut let_in = list.let_in(node, now);
        let_in.retain(|other| !self.standpoint.own.contains(other));
        self.check(node, confirms, choices, &let_in)?;

        let mut contents = Vec::new();
        if confirms.is_none() {
            contents.push(self.entry_against(node, choices, true));
        }
        contents.extend(
            choices
                .also_distrust
                .iter()
                .map(|other| self.entry_against(*other, choices, false)),
        );
        contents.extend(choices.approve.iter().filter_map(|other| {
            Some(Content::Approval(Approval {
                node: *other,
                node_type: now.known_type(*other)?,
                // spec: MTRU#approvals
                admitted_by: list.admitted_by(*other, now).unwrap_or(node),
            }))
        }));

        let after = self.after(&contents, confirms);
        let signers = BTreeSet::from([node])
            .into_iter()
            .chain(choices.also_distrust.iter().copied())
            .collect();
        Ok(Plan {
            review: Review {
                node,
                let_in: self.let_in(node, confirms, choices, &let_in, &after),
                entries: self.entries(&signers, &after),
            },
            contents,
            confirms,
        })
    }

    fn may_distrust(&self, node: NodeId) -> Result<(), ReviewError> {
        ensure!(!self.standpoint.own.contains(&node), ItselfSnafu { node });
        let node_type = self
            .now
            .known_type(node)
            .context(UnknownNodeSnafu { node })?;
        // spec: MESH#node-types
        ensure!(
            self.now
                .standing(self.signer)
                .trusted()
                .is_some_and(|own| own.may_distrust(node_type)),
            MayNotDistrustSnafu { node }
        );
        Ok(())
    }

    // spec: MSHM#reviewing-a-removal
    fn check(
        &self,
        node: NodeId,
        confirms: Option<StatementId>,
        choices: &Choices,
        let_in: &BTreeSet<NodeId>,
    ) -> Result<(), ReviewError> {
        let Self { list, now, .. } = *self;
        ensure!(
            confirms.is_none() || choices.keep.is_empty(),
            NotOursToKeepSnafu
        );
        let mut chosen = BTreeMap::new();
        for (choice, nodes) in [
            ("keep", &choices.keep),
            ("approve", &choices.approve),
            ("distrust", &choices.also_distrust),
        ] {
            for node in nodes {
                ensure!(
                    let_in.contains(node),
                    NotLetInSnafu {
                        node: *node,
                        choice
                    }
                );
                ensure!(
                    chosen.insert(*node, choice).is_none(),
                    ChosenTwiceSnafu { node: *node }
                );
            }
        }
        for other in &choices.keep {
            ensure!(
                self.approvals_of(*other, node).next().is_some(),
                NothingToKeepSnafu { node: *other }
            );
        }
        for other in &choices.approve {
            ensure!(
                self.may_approve(*other),
                MayNotApproveSnafu { node: *other }
            );
        }
        for other in &choices.also_distrust {
            self.may_distrust(*other)?;
        }

        let confirming = confirms.and_then(|entry| list.entry(entry));
        for undone in &choices.undo {
            let entry = list
                .entry(*undone)
                .filter(|entry| {
                    now.state(*undone).is_some()
                        && (entry.signer == node || choices.also_distrust.contains(&entry.signer))
                })
                .context(NotAnEntrySnafu { entry: *undone })?;
            let kept = now
                .applied_against(entry.signer)
                .filter_map(|over| list.entry(over))
                .chain(confirming)
                .any(|over| over.entries_kept.contains(undone));
            ensure!(!kept, KeptInForceSnafu { entry: *undone });
        }
        Ok(())
    }

    fn approvals_of(&self, node: NodeId, by: NodeId) -> impl Iterator<Item = StatementId> {
        self.list
            .approvals_by(by)
            .filter(move |(_, said)| said.node == node)
            .map(|(id, _)| id)
    }

    /// Whether this node could sign an approval that would keep a node trusted
    /// and that it has not signed already.
    fn may_approve(&self, node: NodeId) -> bool {
        let own = self.now.standing(self.signer).trusted();
        self.now.standing(node).trusted().is_some_and(|node_type| {
            own.is_some_and(|own| own.may_admit(node_type))
                && self.approvals_of(node, self.signer).next().is_none()
        })
    }

    fn entry_against(&self, node: NodeId, choices: &Choices, keeps: bool) -> Content {
        // spec: MTRU#entries-by-a-distrusted-signer
        let entries_kept = self
            .list
            .entries()
            .filter(|(id, entry)| entry.signer == node && !choices.undo.contains(id))
            .map(|(id, _)| id)
            .collect();
        // spec: MTRU#approvals-by-a-distrusted-signer
        let approvals_kept = self
            .list
            .approvals_by(node)
            .filter(|(_, said)| keeps && choices.keep.contains(&said.node))
            .map(|(id, _)| id)
            .collect();
        Content::Distrust(DistrustEntry {
            node,
            entries_kept,
            approvals_kept,
            last_heard: None,
        })
    }

    /// How things would stand with these signed and that entry confirmed.
    fn after(&self, contents: &[Content], confirms: Option<StatementId>) -> Assessment {
        let mut list = self.list.clone();
        let mut standpoint = self.standpoint.clone();
        for content in contents {
            let id = statement::id_of(self.signer, self.mesh, content);
            list.insert(id, self.signer, content);
            if matches!(content, Content::Distrust(_)) {
                standpoint.decisions.insert(id, Decision::Accepted);
            }
        }
        if let Some(entry) = confirms {
            standpoint.decisions.insert(entry, Decision::Accepted);
        }
        list.settle(&mut standpoint, self.dormant, self.now).0
    }

    // spec: MTRU#nodes-let-in-by-a-distrusted-signer
    fn let_in(
        &self,
        node: NodeId,
        confirms: Option<StatementId>,
        choices: &Choices,
        let_in: &BTreeSet<NodeId>,
        after: &Assessment,
    ) -> Vec<LetIn> {
        // The approvals about to be signed are not in the list, and count for
        // those they are of.
        let mut through: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
        for (id, by, said) in self.list.approvals() {
            if after.counts(id) {
                through.entry(said.node).or_default().insert(by);
            }
        }
        for approved in &choices.approve {
            through.entry(*approved).or_default().insert(self.signer);
        }
        let confirming = confirms.and_then(|entry| self.list.entry(entry));
        let_in
            .iter()
            .map(|other| {
                let kept = match confirming {
                    Some(entry) => self
                        .approvals_of(*other, node)
                        .any(|approval| entry.approvals_kept.contains(&approval)),
                    None => choices.keep.contains(other),
                };
                LetIn {
                    node: *other,
                    trusted_after: after.standing(*other).trusted().is_some(),
                    through: through.get(other).into_iter().flatten().copied().collect(),
                    kept,
                    may_keep: confirms.is_none()
                        && self.approvals_of(*other, node).next().is_some(),
                    may_approve: self.may_approve(*other),
                }
            })
            .collect()
    }

    // spec: MTRU#entries-by-a-distrusted-signer
    fn entries(&self, signers: &BTreeSet<NodeId>, after: &Assessment) -> Vec<EntryOutcome> {
        let applied =
            |assessment: &Assessment, id| assessment.state(id) == Some(EntryState::Applied);
        self.list
            .entries()
            .filter(|(id, entry)| signers.contains(&entry.signer) && self.now.state(*id).is_some())
            .map(|(id, entry)| EntryOutcome {
                entry: id,
                node: entry.node,
                signer: entry.signer,
                in_force_now: applied(self.now, id),
                in_force_after: applied(after, id),
            })
            .collect()
    }
}
