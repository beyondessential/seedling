use std::collections::{BTreeMap, BTreeSet, VecDeque};

use snafu::{Snafu, ensure};

use super::{GivenType, NodeType, Statements, UNSIGNED, View, list::Removed};
use crate::{
    id::{NodeId, StatementId},
    statement::{Admission, Membership, Reason, Removal},
};

/// What whoever asks for a removal chooses about what follows from it.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// Given for a signer only, or for a node of a type not known here.
    pub reason: Option<Reason>,
    /// The nodes the signer let in that are to stay trusted.
    pub keep: BTreeSet<NodeId>,
    /// The nodes it removed that are not to stay removed.
    pub undo: BTreeSet<NodeId>,
}

/// What follows from a removal with some choices made.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub node: NodeId,
    pub admitted: Vec<LetIn>,
    pub removed: Vec<Dropped>,
    /// The nodes that this one can't tell it would trust, and that would stay in
    /// the mesh only by another's word.
    // spec: MTRU#retired-and-revoked-signers
    pub unread: Vec<NodeId>,
}

/// A node that the node concerned let in, or that one it let in did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LetIn {
    pub node: NodeId,
    pub admitted_by: NodeId,
    pub kept: bool,
}

/// A node that a signer being revoked had removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub node: NodeId,
    pub removed_by: NodeId,
    pub undone: bool,
    pub trusted_after: bool,
}

#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(visibility(pub(crate)))]
pub enum ReviewError {
    #[snafu(display("{node} is not a node this one knows of"))]
    UnknownNode { node: NodeId },
    #[snafu(display("{node} is this node itself"))]
    Itself { node: NodeId },
    #[snafu(display("{node} has been removed already, or has left"))]
    Gone { node: NodeId },
    #[snafu(display("this node may not remove one of the type of {node}"))]
    NotAllowed { node: NodeId },
    #[snafu(display("{node} is a signer, which is either retired or revoked"))]
    NoReason { node: NodeId },
    #[snafu(display("{node} is not a signer, so it is neither retired nor revoked"))]
    NeedlessReason { node: NodeId },
    #[snafu(display("nothing about {node} is there to be chosen"))]
    NoSuchChoice { node: NodeId },
}

/// A review, and the statements that make the change it is of.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub(crate) review: Review,
    pub(crate) said: Vec<Membership>,
}

/// What a change is worked out from.
pub(crate) struct Position<'a> {
    pub(crate) statements: &'a Statements,
    pub(crate) view: &'a View,
    /// The node that is to sign, and then any other of its host's identities.
    pub(crate) own: &'a [NodeId],
}

impl Position<'_> {
    fn me(&self) -> NodeId {
        self.own[0]
    }

    /// What a removal with these choices comes to, or why it can't be made.
    // spec: MTRU#removing-a-node
    // spec: MSHM#reviewing-a-removal
    pub(crate) fn plan(&self, node: NodeId, choices: &Choices) -> Result<Plan, ReviewError> {
        ensure!(!self.own.contains(&node), ItselfSnafu { node });
        // spec: MTRU#removing-a-node
        let node_type = match self.view.standing(node).trusted() {
            Some(trusted) => GivenType::Known(trusted),
            None => match self.view.unread().get(&node) {
                Some(unread) => unread.node_type,
                None if self.view.knows(node) || !self.view.removed(node).is_empty() => {
                    return GoneSnafu { node }.fail();
                }
                None => return UnknownNodeSnafu { node }.fail(),
            },
        };
        let mine = self.view.standing(self.me()).trusted();
        let is_allowed = mine.is_some_and(|mine| mine.may_remove(node_type));
        ensure!(is_allowed, NotAllowedSnafu { node });
        // spec: MTRU#retired-and-revoked-signers
        // spec: MSHM#reviewing-a-removal
        if let GivenType::Known(known) = node_type {
            ensure!(
                !known.signer || choices.reason.is_some(),
                NoReasonSnafu { node }
            );
            ensure!(
                known.signer || choices.reason.is_none(),
                NeedlessReasonSnafu { node }
            );
        }
        let removals = self.removing(node, node_type, choices.reason);
        // spec: MWIR#membership-statements
        let is_member = node_type.known().is_some_and(|known| !known.signer);
        let is_retired = choices.reason == Some(Reason::Retired);
        // An unread node can name whomever it likes, and nobody here went by it.
        // spec: MTRU#retired-and-revoked-signers
        let is_trusted = self.view.standing(node).trusted().is_some();
        if is_trusted && !is_retired && !is_member {
            return self.revoking(removals, choices);
        }

        let chosen = choices.keep.iter().chain(&choices.undo).next();
        if let Some(node) = chosen {
            return NoSuchChoiceSnafu { node: *node }.fail();
        }
        let taken = match is_retired {
            true => self.statements.taking_over(self.view, self.me(), &[node]),
            false => Membership::default(),
        };
        let said = taken.in_parts(removals);
        // spec: MSHM#reviewing-a-removal
        let unread = match is_member {
            true => Vec::new(),
            false => self.no_longer_unread(node, &self.after(&said)),
        };
        Ok(Plan {
            review: Review {
                node,
                admitted: Vec::new(),
                removed: Vec::new(),
                unread,
            },
            said,
        })
    }

    /// What removes a node, which says all that others did in removing it.
    // spec: MWIR#membership-statements
    fn removing(&self, node: NodeId, node_type: GivenType, reason: Option<Reason>) -> Vec<Removal> {
        let pending = self.view.unconfirmed().get(&node).into_iter().flatten();
        let others = pending.map(|removed| Removal {
            node_type,
            reason,
            ..removed.removal.clone()
        });
        let copies = self.statements.copies_of(others, self.me());
        match copies.is_empty() {
            true => vec![Removal {
                reason,
                ..Removal::new(node, node_type)
            }],
            false => copies,
        }
    }

    // spec: MTRU#retired-and-revoked-signers
    fn no_longer_unread(&self, removed: NodeId, after: &View) -> Vec<NodeId> {
        let before = self.view.unread().keys();
        before
            .filter(|node| **node != removed && !self.own.contains(node))
            .filter(|node| !after.unread().contains_key(*node))
            .filter(|node| after.standing(**node).trusted().is_none())
            .copied()
            .collect()
    }

    // spec: MTRU#revoking-a-signer
    fn revoking(&self, removals: Vec<Removal>, choices: &Choices) -> Result<Plan, ReviewError> {
        let node = removals[0].node;
        let admitted = self.let_in(node);
        let dropped: Vec<_> = admitted
            .iter()
            .filter(|(let_in, _)| !choices.keep.contains(let_in))
            .map(|(let_in, _)| *let_in)
            .collect();
        let mut removed = BTreeMap::new();
        for signer in [node].iter().chain(&dropped) {
            for removal in self.statements.counted_removals(self.view, *signer) {
                if !self.own.contains(&removal.node) && removal.node != node {
                    let (_, removals) = removed
                        .entry(removal.node)
                        .or_insert_with(|| (*signer, Vec::new()));
                    removals.push(removal);
                }
            }
        }

        let is_let_in = |node: &NodeId| admitted.iter().any(|(let_in, _)| let_in == node);
        let unknown = choices.keep.iter().find(|node| !is_let_in(node));
        let unknown =
            unknown.or_else(|| choices.undo.iter().find(|node| !removed.contains_key(node)));
        if let Some(node) = unknown {
            return NoSuchChoiceSnafu { node: *node }.fail();
        }

        let mut said = Membership::default();
        for node in &dropped {
            let node_type = self.view.trusted()[node];
            let reason = node_type.signer.then_some(Reason::Revoked);
            said.removes
                .extend(self.removing(*node, node_type.into(), reason));
        }
        let stay_removed = removed
            .iter()
            .filter(|(node, _)| !choices.undo.contains(node) && !dropped.contains(node));
        let stay_removed = stay_removed.flat_map(|(_, (_, removals))| removals.iter().cloned());
        said.removes
            .extend(self.statements.copies_of(stay_removed, self.me()));

        let without = self.after(&said.clone().in_parts(removals.clone()));
        let admit = |node: &NodeId, node_type| Admission::new(*node, node_type);
        let lost = |node: &&NodeId| without.standing(**node).trusted().is_none();
        for node in choices.keep.iter().filter(lost) {
            said.admits.push(admit(node, self.view.trusted()[node]));
        }
        // What undoes a removal is no use where the only admission of the
        // device was by the signer that is no longer gone by.
        for node in choices.undo.iter().filter(lost) {
            let node_type = self.view.known_type(*node);
            if let Some(node_type) = node_type.filter(|_| without.removed(*node).is_empty())
                && self.view.has_type(*node)
            {
                said.admits.push(admit(node, node_type));
            }
        }

        let said = said.in_parts(removals);
        let after = self.after(&said);
        let review = Review {
            node,
            admitted: admitted
                .into_iter()
                .map(|(node, admitted_by)| LetIn {
                    node,
                    admitted_by,
                    kept: choices.keep.contains(&node),
                })
                .collect(),
            removed: removed
                .into_iter()
                .map(|(node, (removed_by, _))| Dropped {
                    node,
                    removed_by,
                    undone: choices.undo.contains(&node),
                    trusted_after: after.standing(node).trusted().is_some(),
                })
                .collect(),
            unread: self.no_longer_unread(node, &after),
        };
        Ok(Plan { review, said })
    }

    /// Every trusted node that a signer admitted, or that was admitted by one
    /// it had admitted, and so on, with who admitted each.
    // spec: MTRU#revoking-a-signer
    fn let_in(&self, signer: NodeId) -> Vec<(NodeId, NodeId)> {
        let mut found = BTreeMap::new();
        let mut next = VecDeque::from([signer]);
        while let Some(admitter) = next.pop_front() {
            for said in self.statements.counted_admissions(self.view, admitter) {
                let node = said.node;
                if node != signer && !self.own.contains(&node) && !found.contains_key(&node) {
                    found.insert(node, admitter);
                    next.push_back(node);
                }
            }
        }
        found.into_iter().collect()
    }

    fn after(&self, said: &[Membership]) -> View {
        let mut statements = self.statements.clone();
        // One statement could not hold all of it, but what it comes to is the
        // same.
        let all = Membership {
            admits: said.iter().flat_map(|said| said.admits.clone()).collect(),
            removes: said.iter().flat_map(|said| said.removes.clone()).collect(),
            ..Membership::default()
        };
        statements.insert(UNSIGNED, self.me(), all);
        statements.seen_by(self.me())
    }

    /// What [`Statements::removals_of`] gives for every node that has been
    /// removed, for what one look through all of them costs.
    // spec: MSHM#listing-removals
    pub(crate) fn removals(&self) -> BTreeMap<NodeId, Vec<Removed>> {
        let mut removals: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (signer, signer_type) in self.view.trusted() {
            if !signer_type.signer && *signer != self.me() {
                continue;
            }
            for removed in self.statements.removals_by(*signer) {
                let node = removed.removal.node;
                if node != *signer && signer_type.may_remove(self.view.type_of(&removed.removal)) {
                    removals.entry(node).or_default().push(removed);
                }
            }
        }
        removals
    }

    /// What an operator starts from in confirming what another host has
    /// removed.
    // spec: MSHM#listing-removals
    // spec: MTRU#removing-a-host-node
    pub(crate) fn starting_choices(
        &self,
        node: NodeId,
        first: StatementId,
        is_dismissed: impl Fn(NodeId) -> bool,
    ) -> Option<Choices> {
        let (signer, said) = self.statements.signed(first)?;
        let reason = match self.view.standing(node).trusted()? {
            NodeType { signer: true, .. } => {
                let removal = said.removes.iter().find(|removal| removal.node == node)?;
                Some(removal.reason.unwrap_or(Reason::Revoked))
            }
            _ => None,
        };
        let mut choices = Choices {
            reason,
            ..Choices::default()
        };
        if reason == Some(Reason::Revoked) {
            // It can have taken that host more statements than one.
            let removals = self.statements.removals_by(signer);
            let gone = removals.map(|removed| removed.removal.node);
            let gone: BTreeSet<_> = gone.filter(|node| !is_dismissed(*node)).collect();
            let stays = |node: &NodeId| !gone.contains(node);
            let review = self.plan(node, &choices).ok()?.review;
            let admitted = review.admitted.iter().map(|let_in| let_in.node);
            choices.keep = admitted.filter(stays).collect();
            let review = self.plan(node, &choices).ok()?.review;
            let removed = review.removed.iter().map(|dropped| dropped.node);
            choices.undo = removed.filter(stays).collect();
        }
        Some(choices)
    }
}
