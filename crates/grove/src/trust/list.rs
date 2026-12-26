use std::{
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map},
    sync::Arc,
};

use super::{NodeType, Standing};
use crate::{
    id::{NodeId, StatementId},
    statement::{Admission, Environment, Membership, Reason, Removal},
};

/// Every membership statement a node holds that it can act on.
#[derive(Clone, Debug, Default)]
pub(crate) struct Statements {
    said: BTreeMap<StatementId, (NodeId, Arc<Membership>)>,
    by: BTreeMap<NodeId, BTreeSet<StatementId>>,
}

/// Stands for the ID of a statement that has yet to be signed. It is that of no
/// statement.
pub(crate) const UNSIGNED: StatementId = StatementId::from_bytes([0; StatementId::LEN]);

/// A removal, with who made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Removed {
    pub(crate) statement: StatementId,
    pub(crate) signer: NodeId,
    pub(crate) removal: Removal,
}

/// What one node makes of the statements it holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct View {
    trusted: BTreeMap<NodeId, NodeType>,
    /// The type that the admissions gone by here give each node, whether or not
    /// it is still trusted.
    types: BTreeMap<NodeId, NodeType>,
    admitted_by: BTreeMap<NodeId, NodeId>,
    departed: BTreeSet<NodeId>,
    /// The removals gone by here, by the node that each removes.
    removed: BTreeMap<NodeId, Vec<Removed>>,
    /// The removals of trusted host nodes that this node can only pass on.
    // spec: MTRU#removing-a-host-node
    unconfirmed: BTreeMap<NodeId, Vec<Removed>>,
    /// Those that each trusted Canopy node gives.
    environments: BTreeMap<NodeId, Environment>,
}

impl Statements {
    pub(crate) fn insert(&mut self, id: StatementId, signer: NodeId, said: Membership) {
        self.said.insert(id, (signer, Arc::new(said)));
        self.by.entry(signer).or_default().insert(id);
    }

    pub(crate) fn remove(&mut self, id: StatementId) {
        if let Some((signer, _)) = self.said.remove(&id)
            && let btree_map::Entry::Occupied(mut held) = self.by.entry(signer)
        {
            held.get_mut().remove(&id);
            if held.get().is_empty() {
                held.remove();
            }
        }
    }

    pub(crate) fn get(&self, id: StatementId) -> Option<&Membership> {
        self.said.get(&id).map(|(_, said)| &**said)
    }

    fn by(&self, signer: NodeId) -> impl Iterator<Item = (StatementId, &Membership)> {
        self.by
            .get(&signer)
            .into_iter()
            .flatten()
            .map(|id| (*id, &*self.said[id].1))
    }

    pub(crate) fn admissions_by(
        &self,
        signer: NodeId,
    ) -> impl Iterator<Item = (StatementId, &Admission)> {
        self.by(signer)
            .flat_map(|(id, said)| said.admits.iter().map(move |admission| (id, admission)))
    }

    /// Every node that has signed an admission of this one.
    pub(crate) fn admitters(&self, node: NodeId) -> impl Iterator<Item = &NodeId> {
        self.by.keys().filter(move |signer| {
            self.admissions_by(**signer)
                .any(|(_, said)| said.node == node)
        })
    }

    pub(crate) fn removals_by(&self, signer: NodeId) -> impl Iterator<Item = Removed> {
        self.by(signer).flat_map(move |(statement, said)| {
            said.removes.iter().map(move |removal| Removed {
                statement,
                signer,
                removal: *removal,
            })
        })
    }

    /// Whom `me` trusts, and why.
    // spec: MTRU#trusted-nodes
    pub(crate) fn seen_by(&self, me: NodeId) -> View {
        self.view(me, true)
    }

    /// The type of each node that `me` would trust if nothing had been removed.
    // spec: MWIR#kept-membership-statements
    pub(crate) fn vouched_for(&self, me: NodeId) -> BTreeMap<NodeId, NodeType> {
        self.view(me, false).trusted
    }

    fn view(&self, me: NodeId, heeds_removals: bool) -> View {
        let mut view = View::default();
        let removed_by = |signers: &[NodeId]| -> BTreeSet<NodeId> {
            let removals = signers.iter().flat_map(|signer| self.removals_by(*signer));
            let removals = removals.filter(|_| heeds_removals);
            removals.map(|removed| removed.removal.node).collect()
        };
        // spec: MTRU#departure
        if heeds_removals {
            view.departed = self
                .by
                .keys()
                .filter(|node| {
                    self.removals_by(**node)
                        .any(|own| own.removal.node == **node)
                })
                .copied()
                .collect();
        }

        let mut hosts = vec![me];
        let refused = removed_by(&hosts);
        let mut next = VecDeque::from([me]);
        while let Some(signer) = next.pop_front() {
            for (_, said) in self.admissions_by(signer) {
                if !said.node_type.host {
                    continue;
                }
                view.note_type(said);
                if refused.contains(&said.node) || view.departed.contains(&said.node) {
                    continue;
                }
                view.trust(said, signer);
                if said.node_type.signer && !hosts.contains(&said.node) {
                    hosts.push(said.node);
                    next.push_back(said.node);
                }
            }
        }

        let refused = removed_by(&hosts);
        let mut signers = hosts.clone();
        for signer in &hosts {
            for (_, said) in self.admissions_by(*signer) {
                if said.node_type != NodeType::DEVICE_SIGNER
                    || view.types.get(&said.node).is_some_and(|known| known.host)
                {
                    continue;
                }
                view.note_type(said);
                if refused.contains(&said.node) || view.departed.contains(&said.node) {
                    continue;
                }
                view.trust(said, *signer);
                if !signers.contains(&said.node) {
                    signers.push(said.node);
                }
            }
        }

        let refused = removed_by(&signers);
        for signer in &signers {
            for (_, said) in self.admissions_by(*signer) {
                if said.node_type != NodeType::DEVICE_MEMBER
                    || view
                        .types
                        .get(&said.node)
                        .is_some_and(|known| *known != NodeType::DEVICE_MEMBER)
                {
                    continue;
                }
                view.note_type(said);
                if !refused.contains(&said.node) && !view.departed.contains(&said.node) {
                    view.trust(said, *signer);
                }
            }
        }
        // A node that nothing admits is in a mesh of one, or has only just come
        // into another's.
        // spec: MJN#meshes-of-one
        let own_type = view.types.get(&me).copied();
        view.trusted
            .insert(me, own_type.unwrap_or(NodeType::HOST_SIGNER));
        view.admitted_by.remove(&me);

        if heeds_removals {
            self.sort_removals(&mut view, me, &hosts, &signers);
            view.environments = hosts
                .iter()
                .filter(|host| **host != me)
                .filter_map(|host| {
                    let given = self
                        .by(*host)
                        .find_map(|(_, said)| said.environment.clone());
                    Some((*host, given?))
                })
                .collect();
        }
        view
    }

    /// Tell the removals that a node goes by from those it can only pass on.
    // spec: MTRU#trusted-nodes
    // spec: MTRU#removing-a-host-node
    fn sort_removals(&self, view: &mut View, me: NodeId, hosts: &[NodeId], signers: &[NodeId]) {
        for signer in signers {
            for removed in self.removals_by(*signer) {
                let node = removed.removal.node;
                if node == *signer {
                    continue;
                }
                let kind = view.type_of(&removed.removal);
                let counts = *signer == me
                    || !kind.host && (hosts.contains(signer) || kind == NodeType::DEVICE_MEMBER);
                let list = if counts {
                    &mut view.removed
                } else if kind.host && hosts.contains(signer) && view.trusted.contains_key(&node) {
                    &mut view.unconfirmed
                } else {
                    continue;
                };
                list.entry(node).or_default().push(removed);
            }
        }
    }

    /// The admissions by a node that count for whoever this is the view of.
    // spec: MTRU#taking-over
    pub(crate) fn counted_admissions(&self, view: &View, signer: NodeId) -> Vec<Admission> {
        let Some(signer_type) = view.trusted.get(&signer) else {
            return Vec::new();
        };
        self.admissions_by(signer)
            .map(|(_, said)| *said)
            .filter(|said| {
                let same_step = view.trusted.get(&said.node).is_some_and(|known| {
                    known.host == said.node_type.host
                        && (known.host || known.signer == said.node_type.signer)
                });
                same_step && signer_type.may_admit(said.node_type) && said.node != signer
            })
            .collect()
    }

    /// The removals of device nodes by a node that count for whoever this is
    /// the view of.
    // spec: MTRU#taking-over
    pub(crate) fn counted_removals(&self, view: &View, signer: NodeId) -> Vec<Removal> {
        let Some(signer_type) = view.trusted.get(&signer) else {
            return Vec::new();
        };
        self.removals_by(signer)
            .map(|removed| Removal {
                node_type: view.type_of(&removed.removal),
                ..removed.removal
            })
            .filter(|removal| {
                !removal.node_type.host
                    && signer_type.signer
                    && signer_type.may_remove(removal.node_type)
                    && removal.node != signer
            })
            .collect()
    }

    /// What `me` signs to have everything that a signer did, and that counted,
    /// go on counting. What `me` has signed already is left out.
    // spec: MTRU#taking-over
    pub(crate) fn taking_over(&self, view: &View, me: NodeId, signers: &[NodeId]) -> Membership {
        let mut admits: BTreeMap<NodeId, Admission> = BTreeMap::new();
        let mut removes: BTreeMap<NodeId, Removal> = BTreeMap::new();
        for signer in signers {
            for said in self.counted_admissions(view, *signer) {
                let own = self
                    .admissions_by(me)
                    .any(|(_, own)| (own.node, own.node_type) == (said.node, said.node_type));
                if said.node != me && !own && !signers.contains(&said.node) {
                    admits
                        .entry(said.node)
                        .and_modify(|held| held.node_type = held.node_type.and(said.node_type))
                        .or_insert(said);
                }
            }
            for removal in self.counted_removals(view, *signer) {
                let own = self
                    .removals_by(me)
                    .any(|own| own.removal.node == removal.node);
                if !own {
                    removes.entry(removal.node).or_insert(removal);
                }
            }
        }
        Membership {
            admits: admits.into_values().collect(),
            removes: removes.into_values().collect(),
            ..Membership::default()
        }
    }

    /// Come to hold statements, and bring what `me` makes of them up to date.
    /// `sign` is given whatever `me` has to say before it can go by one of
    /// them, and is to give back the ID of the statement that says it.
    // spec: MTRU#taking-over
    pub(crate) fn hear(
        &mut self,
        heard: impl IntoIterator<Item = (StatementId, NodeId, Membership)>,
        me: NodeId,
        view: &mut View,
        sign: &mut dyn FnMut(&Membership) -> StatementId,
    ) {
        // Those that remove nothing are taken in first. A signer named by one
        // of the others is then taken over from with all that has come.
        let (removing, admitting): (Vec<_>, Vec<_>) = heard
            .into_iter()
            .partition(|(_, _, said)| !said.removes.is_empty());
        if !admitting.is_empty() {
            for (id, signer, said) in admitting {
                self.insert(id, signer, said);
            }
            *view = self.seen_by(me);
        }
        for (id, signer, said) in removing {
            self.insert(id, signer, said);
            let mut after = self.seen_by(me);
            let is_host = after.standing(me).trusted().is_some_and(|own| own.host);
            let gone = match is_host {
                true => self.gone_for_good(view, &after, me, id),
                false => Vec::new(),
            };
            let taken = self.taking_over(view, me, &gone);
            if !taken.is_empty() {
                self.insert(sign(&taken), me, taken);
                after = self.seen_by(me);
            }
            *view = after;
        }
    }

    /// The signers that a statement has `me` stop trusting, whose work is to go
    /// on counting.
    // spec: MTRU#taking-over
    fn gone_for_good(
        &self,
        before: &View,
        after: &View,
        me: NodeId,
        id: StatementId,
    ) -> Vec<NodeId> {
        let was_signer = |view: &View, node| {
            let known = view.standing(node).trusted();
            known.is_some_and(|known| known.signer)
        };
        let (signer, said) = &self.said[&id];
        said.removes
            .iter()
            .filter(|removal| {
                let node = removal.node;
                let goes_by = |removed: &Removed| removed.statement == id;
                let left = node == *signer;
                let retired = removal.reason == Some(Reason::Retired)
                    && after.removed(node).iter().any(goes_by);
                node != me
                    && was_signer(before, node)
                    && !was_signer(after, node)
                    && (left || retired)
            })
            .map(|removal| removal.node)
            .collect()
    }

    /// Every statement gone by that admits a node, that admits the signer of
    /// one of these, and so on.
    // spec: MWIR#untrusted-nodes
    pub(crate) fn admissions_of(&self, view: &View, node: NodeId) -> BTreeSet<StatementId> {
        let mut found = BTreeSet::new();
        let mut shown = BTreeSet::from([node]);
        let mut next = vec![node];
        while let Some(node) = next.pop() {
            for (signer, signer_type) in &view.trusted {
                let mut admits = self
                    .admissions_by(*signer)
                    .filter(|(_, said)| said.node == node && signer_type.may_admit(said.node_type))
                    .map(|(id, _)| id)
                    .peekable();
                if admits.peek().is_some() && shown.insert(*signer) {
                    next.push(*signer);
                }
                found.extend(admits);
            }
        }
        found
    }

    /// Every removal of a node by another that is trusted and may remove it,
    /// confirmed or not.
    // spec: MJN#admission
    // spec: MSHM#listing-removals
    pub(crate) fn removals_of(&self, view: &View, me: NodeId, node: NodeId) -> Vec<Removed> {
        let signers = view.trusted.iter().filter(|(signer, signer_type)| {
            **signer != node && (signer_type.signer || **signer == me)
        });
        signers
            .flat_map(|(signer, signer_type)| {
                self.removals_by(*signer).filter(move |removed| {
                    removed.removal.node == node
                        && signer_type.may_remove(view.type_of(&removed.removal))
                })
            })
            .collect()
    }
}

impl View {
    fn note_type(&mut self, said: &Admission) {
        self.types
            .entry(said.node)
            .and_modify(|known| *known = known.and(said.node_type))
            .or_insert(said.node_type);
    }

    /// The first to admit a node is the nearest to whoever this is the view of.
    fn trust(&mut self, said: &Admission, signer: NodeId) {
        self.trusted
            .entry(said.node)
            .and_modify(|known| *known = known.and(said.node_type))
            .or_insert(said.node_type);
        self.admitted_by.entry(said.node).or_insert(signer);
    }

    // spec: MWIR#membership-statements
    pub(crate) fn type_of(&self, removal: &Removal) -> NodeType {
        let known = self.types.get(&removal.node);
        known.copied().unwrap_or(removal.node_type)
    }

    pub(crate) fn standing(&self, node: NodeId) -> Standing {
        if let Some(node_type) = self.trusted.get(&node) {
            Standing::Trusted(*node_type)
        } else if self.departed.contains(&node) {
            Standing::Departed
        } else if self.removed.contains_key(&node) {
            Standing::Removed
        } else {
            Standing::Unknown
        }
    }

    pub(crate) fn has_departed(&self, node: NodeId) -> bool {
        self.departed.contains(&node)
    }

    pub(crate) fn trusted(&self) -> &BTreeMap<NodeId, NodeType> {
        &self.trusted
    }

    /// The type of a node that is trusted, or that was before it was removed or
    /// it left.
    pub(crate) fn known_type(&self, node: NodeId) -> Option<NodeType> {
        let types = self.trusted.get(&node).or_else(|| self.types.get(&node));
        types
            .copied()
            .or_else(|| Some(self.removed(node).first()?.removal.node_type))
    }

    /// Every node that an admission gone by here is of.
    pub(crate) fn known(&self) -> impl Iterator<Item = NodeId> {
        self.types.keys().copied()
    }

    /// Whether any admission gone by gives the node a type.
    pub(crate) fn has_type(&self, node: NodeId) -> bool {
        self.types.contains_key(&node)
    }

    pub(crate) fn admitted_by(&self, node: NodeId) -> Option<NodeId> {
        self.admitted_by.get(&node).copied()
    }

    /// The removals of a node that are gone by.
    pub(crate) fn removed(&self, node: NodeId) -> &[Removed] {
        self.removed.get(&node).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn all_removed(&self) -> &BTreeMap<NodeId, Vec<Removed>> {
        &self.removed
    }

    pub(crate) fn unconfirmed(&self) -> &BTreeMap<NodeId, Vec<Removed>> {
        &self.unconfirmed
    }

    pub(crate) fn environments(&self) -> &BTreeMap<NodeId, Environment> {
        &self.environments
    }

    /// Every host node there has been reason to trust.
    // spec: MCON#finding-peers
    pub(crate) fn known_hosts(&self) -> impl Iterator<Item = NodeId> {
        let hosts = self.types.iter().filter(|(_, node_type)| node_type.host);
        hosts.map(|(node, _)| *node)
    }
}

#[cfg(test)]
mod tests;
