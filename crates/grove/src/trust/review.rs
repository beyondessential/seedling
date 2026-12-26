use std::collections::{BTreeMap, BTreeSet, VecDeque};

use snafu::{OptionExt, Snafu, ensure};

use super::{NodeType, Statements, UNSIGNED, View};
use crate::{
    id::{NodeId, StatementId},
    statement::{Admission, Membership, Reason, Removal},
};

/// What whoever asks for a removal chooses about what follows from it.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// Given for a signer only.
    pub reason: Option<Reason>,
    /// The nodes the signer let in that are to stay trusted.
    pub keep: BTreeSet<NodeId>,
    /// The devices it removed that are not to stay removed.
    pub undo: BTreeSet<NodeId>,
}

/// What follows from a removal with some choices made.
// spec: MSHM#reviewing-a-removal
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub node: NodeId,
    pub admitted: Vec<LetIn>,
    pub removed: Vec<Dropped>,
}

/// A node that the node concerned let in, or that one it let in did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LetIn {
    pub node: NodeId,
    pub admitted_by: NodeId,
    pub kept: bool,
}

/// A device node that a signer being revoked had removed.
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

/// A review, and the statement that makes the change it is of.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub(crate) review: Review,
    pub(crate) said: Membership,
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
        let trusted = self.view.standing(node).trusted();
        if trusted.is_none() && self.view.known_type(node).is_some() {
            return GoneSnafu { node }.fail();
        }
        let node_type = trusted.context(UnknownNodeSnafu { node })?;
        let mine = self.view.standing(self.me()).trusted();
        ensure!(
            mine.is_some_and(|mine| mine.may_remove(node_type)),
            NotAllowedSnafu { node }
        );
        // spec: MTRU#retired-and-revoked-signers
        ensure!(
            !node_type.signer || choices.reason.is_some(),
            NoReasonSnafu { node }
        );
        ensure!(
            node_type.signer || choices.reason.is_none(),
            NeedlessReasonSnafu { node }
        );
        let removal = Removal {
            node,
            node_type,
            reason: choices.reason,
        };
        if choices.reason == Some(Reason::Revoked) {
            return self.revoking(removal, choices);
        }

        let chosen = choices.keep.iter().chain(&choices.undo).next();
        if let Some(node) = chosen {
            return NoSuchChoiceSnafu { node: *node }.fail();
        }
        let mut said = match choices.reason {
            Some(_) => self.statements.taking_over(self.view, self.me(), &[node]),
            None => Membership::default(),
        };
        said.removes.push(removal);
        Ok(Plan {
            review: Review {
                node,
                admitted: Vec::new(),
                removed: Vec::new(),
            },
            said,
        })
    }

    // spec: MTRU#revoking-a-signer
    fn revoking(&self, removal: Removal, choices: &Choices) -> Result<Plan, ReviewError> {
        let node = removal.node;
        let admitted = self.let_in(node);
        let dropped: Vec<_> = admitted
            .iter()
            .filter(|(let_in, _)| !choices.keep.contains(let_in))
            .map(|(let_in, _)| *let_in)
            .collect();
        let mut removed = BTreeMap::new();
        for signer in [node].iter().chain(&dropped) {
            for removal in self.statements.counted_removals(self.view, *signer) {
                if !self.own.contains(&removal.node) {
                    removed.entry(removal.node).or_insert((*signer, removal));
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

        let mut said = Membership {
            removes: vec![removal],
            ..Membership::default()
        };
        for node in &dropped {
            let node_type = self.view.trusted()[node];
            said.removes.push(Removal {
                node: *node,
                node_type,
                reason: node_type.signer.then_some(Reason::Revoked),
            });
        }
        let stay_removed = removed
            .iter()
            .filter(|(node, _)| !choices.undo.contains(node));
        said.removes
            .extend(stay_removed.map(|(_, (_, removal))| *removal));

        let without = self.after(&said);
        let admit = |node: &NodeId, node_type| Admission {
            node: *node,
            node_type,
            invited_by: None,
        };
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

    fn after(&self, said: &Membership) -> View {
        let mut statements = self.statements.clone();
        statements.insert(UNSIGNED, self.me(), said.clone());
        statements.seen_by(self.me())
    }

    /// What an operator starts from in confirming what another host has
    /// removed.
    // spec: MSHM#listing-removals
    pub(crate) fn starting_choices(&self, node: NodeId, first: StatementId) -> Option<Choices> {
        let removes = &self.statements.get(first)?.removes;
        let reason = match self.view.standing(node).trusted()? {
            NodeType { signer: true, .. } => {
                let removal = removes.iter().find(|removal| removal.node == node)?;
                Some(removal.reason.unwrap_or(Reason::Revoked))
            }
            _ => None,
        };
        let mut choices = Choices {
            reason,
            ..Choices::default()
        };
        if reason == Some(Reason::Revoked) {
            let stays = |node: &NodeId| !removes.iter().any(|removal| removal.node == *node);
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
