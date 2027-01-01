use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map},
    sync::Arc,
};

use super::{GivenType, NodeType, Standing};
use crate::{
    id::{NodeId, StatementId},
    statement::{Admission, Environment, Membership, Reason, Removal, UnknownFields},
};

#[cfg(test)]
thread_local! {
    /// How many times a view has been worked out.
    pub(crate) static WORKED_OUT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Every membership statement a node holds that it can act on.
#[derive(Clone, Debug, Default)]
pub(crate) struct Statements {
    said: BTreeMap<StatementId, (NodeId, Arc<Membership>)>,
    by: BTreeMap<NodeId, BTreeSet<StatementId>>,
    /// Whom a node was last found to [vouch for](Self::vouched_for), and which node.
    /// It is forgotten with each statement that comes or goes by a signer that it
    /// [went by](Vouched::went_by).
    vouched: RefCell<Option<(NodeId, Arc<Vouched>)>>,
}

/// Stands for the ID of a statement that has yet to be signed. It is that of no
/// statement.
pub(crate) const UNSIGNED: StatementId = StatementId::from_bytes([0; StatementId::LEN]);

/// The most removals of one node that another signs to say all that others did.
// spec: MWIR#membership-statements
const MAX_COPIES: usize = 16;

/// A removal, with who made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Removed {
    pub(crate) statement: StatementId,
    pub(crate) signer: NodeId,
    pub(crate) removal: Removal,
}

/// What is known of a node that would be trusted if every admission held could be
/// read.
// spec: MTRU#unread-node
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Unread {
    pub(crate) node_type: GivenType,
    pub(crate) admitted_by: NodeId,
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
    unread: BTreeMap<NodeId, Unread>,
    /// Those that would be unread if they hadn't left.
    unread_departed: BTreeSet<NodeId>,
    /// The type first given to each node that is unread, or would be if nothing had
    /// been removed.
    unread_types: BTreeMap<NodeId, GivenType>,
    /// What hosts call each node that they admit in a way that can't be read.
    called_by_hosts: BTreeMap<NodeId, BTreeSet<GivenType>>,
    /// Those that each trusted Canopy node gives.
    environments: BTreeMap<NodeId, Environment>,
}

/// Whom one node would trust if nothing had been removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Vouched {
    trusted: BTreeMap<NodeId, NodeType>,
    /// Of those that would be unread, only the ones that a signer admits.
    unread: BTreeMap<NodeId, Unread>,
    /// The signers that this was worked out from.
    went_by: BTreeSet<NodeId>,
}

impl Vouched {
    pub(crate) fn trusted(&self, node: NodeId) -> Option<NodeType> {
        self.trusted.get(&node).copied()
    }

    pub(crate) fn is_unread(&self, node: NodeId) -> bool {
        self.unread.contains_key(&node)
    }
}

impl Statements {
    fn changed_by(&mut self, signer: NodeId) {
        let vouched = self.vouched.get_mut();
        vouched.take_if(|(_, vouched)| vouched.went_by.contains(&signer));
    }

    pub(crate) fn insert(&mut self, id: StatementId, signer: NodeId, said: Membership) {
        self.changed_by(signer);
        self.said.insert(id, (signer, Arc::new(said)));
        self.by.entry(signer).or_default().insert(id);
    }

    pub(crate) fn remove(&mut self, id: StatementId) {
        let Some((signer, _)) = self.said.remove(&id) else {
            return;
        };
        self.changed_by(signer);
        if let btree_map::Entry::Occupied(mut held) = self.by.entry(signer) {
            held.get_mut().remove(&id);
            if held.get().is_empty() {
                held.remove();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn get(&self, id: StatementId) -> Option<&Membership> {
        self.signed(id).map(|(_, said)| said)
    }

    /// Who signed a statement, and what it says.
    pub(crate) fn signed(&self, id: StatementId) -> Option<(NodeId, &Membership)> {
        self.said.get(&id).map(|(signer, said)| (*signer, &**said))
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

    /// The statement by which a node says just this, where there is one.
    pub(crate) fn said_by(&self, node: NodeId, what: &Membership) -> Option<StatementId> {
        let said = self.by(node).find(|(_, said)| *said == what);
        said.map(|(id, _)| id)
    }

    /// The statement by which a node has left for good.
    // spec: MTRU#departure
    pub(crate) fn departure_of(&self, node: NodeId) -> Option<StatementId> {
        let mut own = self.removals_by(node);
        let left = own.find(|own| own.removal.node == node);
        left.map(|own| own.statement)
    }

    /// Every node that a signer admits, whether or not that can be gone by.
    pub(crate) fn all_admitted_by(&self, signer: NodeId) -> impl Iterator<Item = NodeId> {
        self.by(signer)
            .flat_map(|(_, said)| said.all_admitted())
            .map(|(node, _)| node)
    }

    pub(crate) fn removals_by(&self, signer: NodeId) -> impl Iterator<Item = Removed> {
        self.by(signer).flat_map(move |(statement, said)| {
            said.removes.iter().map(move |removal| Removed {
                statement,
                signer,
                removal: removal.clone(),
            })
        })
    }

    /// Whom `me` trusts, and why.
    // spec: MTRU#trusted-nodes
    pub(crate) fn seen_by(&self, me: NodeId) -> View {
        self.view(me, true).0
    }

    /// What `me` would make of them and of the `new` ones if nothing had been
    /// removed, going by what each node admits that a host signer calls a device
    /// signer, whatever another calls it.
    // spec: MWIR#kept-membership-statements
    pub(crate) fn vouched_for(
        &self,
        me: NodeId,
        new: &[(StatementId, NodeId, &Membership)],
    ) -> Arc<Vouched> {
        // By anyone else, they change nothing, and could come again and again.
        let goes_by_new = |vouched: &Vouched| {
            let mut signers = new.iter().map(|(_, signer, _)| signer);
            signers.any(|signer| vouched.went_by.contains(signer))
        };
        if let Some((node, vouched)) = &*self.vouched.borrow()
            && *node == me
            && !goes_by_new(vouched)
        {
            return vouched.clone();
        }
        let mut all = Cow::Borrowed(self);
        for (id, signer, said) in new {
            all.to_mut().insert(*id, *signer, (*said).clone());
        }
        let vouched = Arc::new(all.vouched_by(me));
        if !goes_by_new(&vouched) {
            self.vouched.replace(Some((me, vouched.clone())));
        }
        vouched
    }

    fn vouched_by(&self, me: NodeId) -> Vouched {
        let (view, signers) = self.view(me, false);
        Vouched {
            trusted: view.trusted,
            unread: view.unread,
            went_by: signers.into_iter().collect(),
        }
    }

    /// With it are the signers that whom to trust was worked out from. Nobody has been
    /// removed or has departed in one that doesn't heed removals.
    fn view(&self, me: NodeId, heeds_removals: bool) -> (View, Vec<NodeId>) {
        #[cfg(test)]
        WORKED_OUT.set(WORKED_OUT.get() + 1);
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
                .filter(|node| self.departure_of(**node).is_some())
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

        let unread = hosts.iter().flat_map(|host| self.by(*host));
        for said in unread.flat_map(|(_, said)| &said.unread) {
            let called = view.called_by_hosts.entry(said.node).or_default();
            called.insert(said.node_type);
        }

        let mut signers = hosts.clone();
        for step in [NodeType::DEVICE_SIGNER, NodeType::DEVICE_MEMBER] {
            let refused = removed_by(&signers);
            // A host that has been removed could otherwise have the statements of a
            // device signer, and of those it let in, be let go of.
            // spec: MWIR#kept-membership-statements
            let goes_by_any = step.signer && !heeds_removals;
            for signer in signers.clone() {
                let is_host = hosts.contains(&signer);
                for (_, said) in self.admissions_by(signer) {
                    if said.node_type != step {
                        continue;
                    }
                    if goes_by_any && !signers.contains(&said.node) {
                        signers.push(said.node);
                    }
                    let known = view.types.get(&said.node);
                    if known.is_some_and(|known| *known != step) {
                        continue;
                    }
                    if !goes_by_any && view.hosts_rule_out(said, is_host) {
                        continue;
                    }
                    view.note_type(said);
                    if refused.contains(&said.node) || view.departed.contains(&said.node) {
                        continue;
                    }
                    view.trust(said, signer);
                    if step.signer && !signers.contains(&said.node) {
                        signers.push(said.node);
                    }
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
        self.find_unread(&mut view, me, &hosts, &signers, heeds_removals);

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
        (view, signers)
    }

    /// Find the nodes that only something not known here keeps from being
    /// trusted.
    // spec: MWIR#membership-statements
    fn find_unread(
        &self,
        view: &mut View,
        me: NodeId,
        hosts: &[NodeId],
        signers: &[NodeId],
        heeds_removals: bool,
    ) {
        // The first to come gives a node its type, which is never to be that of a
        // later step than another says. No device has a say in it where a host does,
        // and a host that gives a type not known here knows of more than others.
        let mut first: BTreeMap<_, (NodeId, GivenType)> = BTreeMap::new();
        for signer in signers {
            // A device signer can have been trusted as a host member.
            let is_host = hosts.contains(signer);
            let own_type = if is_host {
                view.trusted[signer]
            } else {
                NodeType::DEVICE_SIGNER
            };
            let unread = self.by(*signer).flat_map(|(_, said)| &said.unread);
            let counted = unread.filter(|said| *signer == me || own_type.may_admit(said.node_type));
            for said in counted {
                let known = said.node_type.known();
                let step = known.unwrap_or(NodeType::DEVICE_MEMBER).step();
                let place = (step, !is_host, known.is_some(), said.node);
                first
                    .entry(place)
                    .and_modify(|(_, given)| *given = given.and(said.node_type))
                    .or_insert((*signer, said.node_type));
            }
        }
        if first.is_empty() {
            return;
        }
        let first = first.into_iter();
        let mut next: VecDeque<_> = first
            .map(|((.., node), (signer, node_type))| (node, signer, node_type))
            .collect();
        let mut removals: BTreeMap<NodeId, Vec<Removed>> = BTreeMap::new();
        for signer in signers.iter().filter(|_| heeds_removals) {
            for removed in self.removals_by(*signer) {
                removals
                    .entry(removed.removal.node)
                    .or_default()
                    .push(removed);
            }
        }
        // What only an unread node that is gone admits comes last, for its type.
        // Whoever removed it could otherwise say of what type those nodes are.
        // spec: MWIR#membership-statements
        let mut by_gone = VecDeque::new();
        loop {
            let is_by_gone = next.is_empty();
            let found = next.pop_front().or_else(|| by_gone.pop_front());
            let Some((node, admitted_by, node_type)) = found else {
                break;
            };
            if view.trusted.contains_key(&node) || view.unread_types.contains_key(&node) {
                continue;
            }
            view.unread_types.insert(node, node_type);
            let mut removals = removals.get(&node).into_iter().flatten();
            let has_departed = view.departed.contains(&node);
            let is_removed = is_by_gone || removals.any(|removed| view.counts(removed, me));
            let is_gone = is_removed || has_departed;
            if has_departed && !is_removed && !view.types.contains_key(&node) {
                view.unread_departed.insert(node);
            }
            if !is_gone {
                let found = Unread {
                    node_type,
                    admitted_by,
                };
                view.unread.insert(node, found);
            }
            // It could have said more than is kept, and nothing asks for that.
            if !heeds_removals {
                continue;
            }
            let admitted = self.by(node).flat_map(|(_, said)| said.all_admitted());
            let next = if is_gone { &mut by_gone } else { &mut next };
            next.extend(admitted.map(|(admitted, node_type)| (admitted, node, node_type)));
        }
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
                let is_host = view.type_of(&removed.removal).is_host();
                let list = if view.counts(&removed, me) {
                    &mut view.removed
                } else if is_host && hosts.contains(signer) && view.trusted.contains_key(&node) {
                    &mut view.unconfirmed
                } else {
                    continue;
                };
                list.entry(node).or_default().push(removed);
            }
        }
    }

    /// The admissions by a node of others that are trusted, which count for whoever
    /// this is the view of.
    // spec: MTRU#taking-over
    pub(crate) fn counted_admissions(&self, view: &View, signer: NodeId) -> Vec<Admission> {
        self.admissions_by(signer)
            .map(|(_, said)| *said)
            .filter(|said| said.node != signer && view.counts_admission(said, signer))
            .collect()
    }

    /// The removals by a node that count for whoever this is the view of without
    /// anyone having to confirm them.
    // spec: MTRU#taking-over
    pub(crate) fn counted_removals(&self, view: &View, signer: NodeId) -> Vec<Removal> {
        self.removals_by(signer)
            .filter(|removed| view.counts_for_others(removed))
            .map(|removed| Removal {
                node_type: view.type_of(&removed.removal),
                ..removed.removal
            })
            .collect()
    }

    /// What `me` signs to have what a signer did go on counting, as far as `me` went
    /// by that and can judge it. What `me` has signed already is left out. A node is
    /// removed more than once where the others said different things of it, so
    /// this is to be signed [in parts](Membership::in_parts).
    // spec: MTRU#taking-over
    pub(crate) fn taking_over(&self, view: &View, me: NodeId, signers: &[NodeId]) -> Membership {
        let mut admits: BTreeMap<NodeId, Admission> = BTreeMap::new();
        let mut removals = Vec::new();
        let may_be_hosts = match signers {
            [] => BTreeSet::new(),
            _ => self.may_be_hosts(me),
        };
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
            let counted = self.counted_removals(view, *signer).into_iter();
            removals.extend(counted.filter(|removal| {
                removal.node_type.known().is_some() && !may_be_hosts.contains(&removal.node)
            }));
        }
        Membership {
            admits: admits.into_values().collect(),
            removes: self.copies_of(removals, me),
            ..Membership::default()
        }
    }

    /// Every node that is a host for all that `me` can judge, as an admission gives
    /// it the type of one or a type not known here. That is by `me`, or by another
    /// of these that `me` hasn't removed. Whom another has removed still counts,
    /// since that may be undone and what `me` signs can't be.
    // spec: MTRU#taking-over
    fn may_be_hosts(&self, me: NodeId) -> BTreeSet<NodeId> {
        let removed: BTreeSet<_> = self.removals_by(me).map(|own| own.removal.node).collect();
        let (mut found, mut signers) = (BTreeSet::new(), BTreeSet::from([me]));
        let mut next = vec![me];
        while let Some(signer) = next.pop() {
            for (node, given) in self.by(signer).flat_map(|(_, said)| said.all_admitted()) {
                let known = given.known();
                if known.is_some_and(|known| !known.host) {
                    continue;
                }
                found.insert(node);
                let may_sign = known.is_none_or(|known| known.signer) && !removed.contains(&node);
                if may_sign && signers.insert(node) {
                    next.push(node);
                }
            }
        }
        found
    }

    /// What `me` has yet to say to remove each of these nodes as others have,
    /// with everything that they say which isn't known here.
    // spec: MWIR#membership-statements
    pub(crate) fn copies_of(
        &self,
        removals: impl IntoIterator<Item = Removal>,
        me: NodeId,
    ) -> Vec<Removal> {
        let mut said: BTreeMap<NodeId, BTreeSet<UnknownFields>> = BTreeMap::new();
        for own in self.removals_by(me) {
            let own = own.removal;
            said.entry(own.node).or_default().insert(own.unknown);
        }
        let mut copies: BTreeMap<NodeId, BTreeMap<UnknownFields, Removal>> = BTreeMap::new();
        for removal in removals {
            let said = said.get(&removal.node);
            // One that says nothing more covers every other.
            let is_said = said.is_some_and(|said| {
                said.contains(&removal.unknown) || said.contains(&UnknownFields::default())
            });
            if !is_said {
                let copies = copies.entry(removal.node).or_default();
                copies.entry(removal.unknown.clone()).or_insert(removal);
            }
        }
        let copies = copies.into_iter().flat_map(|(node, mut copies)| {
            let so_far = said.get(&node).map_or(0, BTreeSet::len);
            if so_far + copies.len() > MAX_COPIES
                && let Some((_, removal)) = copies.pop_first()
            {
                let unknown = UnknownFields::default();
                copies = BTreeMap::from([(unknown.clone(), Removal { unknown, ..removal })]);
            }
            copies.into_values()
        });
        copies.collect()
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
        // The view waits until something depends on it, as there can be a great many.
        // Every signer is in it meanwhile, unless it `may_lack_signers`.
        let (mut is_behind, mut may_lack_signers) = (false, false);
        for (id, signer, said) in admitting.into_iter().chain(removing) {
            let is_for_good = |removal: &Removal| {
                removal.node == signer || removal.reason == Some(Reason::Retired)
            };
            if said.removes.iter().any(is_for_good) && std::mem::take(&mut may_lack_signers) {
                *view = self.seen_by(me);
                is_behind = false;
            }
            let signer_type = |node| view.trusted.get(&node).filter(|known| known.signer);
            let is_own = signer == me;
            let is_by_host = is_own || signer_type(signer).is_some_and(|own| own.host);
            // No host is removed by another but itself.
            // spec: MTRU#removing-a-host-node
            let mut for_good = said.removes.iter().filter(|removal| is_for_good(removal));
            let may_take_over = for_good.any(|removal| {
                signer_type(removal.node).is_some_and(|known| {
                    removal.node == signer || is_own || is_by_host && !known.host
                })
            });
            if !may_take_over {
                // Only a host admits signers, and whom a host had removed is trusted
                // again once this node has removed that host.
                // spec: MTRU#trusted-nodes
                let admits_any = said.all_admitted().next().is_some();
                may_lack_signers |= is_own || is_by_host && admits_any;
                is_behind = true;
                self.insert(id, signer, said);
                continue;
            }
            if std::mem::take(&mut is_behind) {
                *view = self.seen_by(me);
            }
            self.insert(id, signer, said);
            let mut after = self.seen_by(me);
            let is_host = after.standing(me).trusted().is_some_and(|own| own.host);
            let gone = match is_host {
                true => self.gone_for_good(view, &after, me, id),
                false => Vec::new(),
            };
            let taken = self.taking_over(view, me, &gone);
            if !taken.is_empty() {
                for part in taken.in_parts(Vec::new()) {
                    self.insert(sign(&part), me, part);
                }
                after = self.seen_by(me);
            }
            *view = after;
        }
        if is_behind {
            *view = self.seen_by(me);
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
            for signer in view.trusted.keys() {
                let mut admits = self
                    .admissions_by(*signer)
                    .filter(|(_, said)| said.node == node && view.counts_admission(said, *signer))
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
    pub(crate) fn type_of(&self, removal: &Removal) -> GivenType {
        let known = self.types.get(&removal.node).copied();
        known
            .map(GivenType::Known)
            .or_else(|| self.unread_types.get(&removal.node).copied())
            .unwrap_or(removal.node_type)
    }

    /// Whether the admissions by hosts that can't be read keep another from
    /// counting, which is by a host or by a device.
    // spec: MWIR#membership-statements
    fn hosts_rule_out(&self, said: &Admission, is_by_host: bool) -> bool {
        let called = self.called_by_hosts.get(&said.node);
        called.into_iter().flatten().any(|called| match called {
            GivenType::Known(known) => known.step() < said.node_type.step(),
            GivenType::Unknown(_) => !is_by_host,
        })
    }

    /// Whether the admission of a trusted node counts for other nodes than its
    /// signer.
    // spec: MTRU#trusted-nodes
    fn counts_admission(&self, said: &Admission, signer: NodeId) -> bool {
        let known = self.trusted.get(&said.node);
        let own = self.trusted.get(&signer);
        known.is_some_and(|known| known.step() == said.node_type.step())
            && own.is_some_and(|own| {
                own.may_admit(said.node_type) && !self.hosts_rule_out(said, own.host)
            })
    }

    /// Whether `me`, whose view this is, goes by a removal. Its signer is to be
    /// one whose statements count.
    // spec: MTRU#trusted-nodes
    fn counts(&self, removed: &Removed, me: NodeId) -> bool {
        let is_own = removed.signer == me && removed.removal.node != me;
        is_own || self.counts_for_others(removed)
    }

    /// Whether other nodes than its signer go by a removal, without an operator of
    /// theirs having to confirm it.
    // spec: MTRU#trusted-nodes
    fn counts_for_others(&self, removed: &Removed) -> bool {
        let given = self.type_of(&removed.removal);
        let own = self.trusted.get(&removed.signer);
        removed.signer != removed.removal.node
            && !given.is_host()
            && own.is_some_and(|own| own.signer && own.may_remove(given))
    }

    /// The nodes that would be trusted if every admission held could be read.
    // spec: MTRU#unread-node
    pub(crate) fn unread(&self) -> &BTreeMap<NodeId, Unread> {
        &self.unread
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
            .or_else(|| self.unread.get(&node)?.node_type.known())
            .or_else(|| self.type_of(&self.removed(node).first()?.removal).known())
    }

    /// Every node that an admission gone by here is of, whether or not that can
    /// be read, those that have left among them.
    pub(crate) fn known(&self) -> impl Iterator<Item = NodeId> {
        let known = self.types.keys().chain(self.unread.keys());
        known.chain(&self.unread_departed).copied()
    }

    /// Whether it is one of those [known](Self::known).
    pub(crate) fn knows(&self, node: NodeId) -> bool {
        self.types.contains_key(&node)
            || self.unread.contains_key(&node)
            || self.unread_departed.contains(&node)
    }

    /// Whether a node is unread, or would be if it hadn't been removed and hadn't
    /// left.
    pub(crate) fn would_be_unread(&self, node: NodeId) -> bool {
        self.unread_types.contains_key(&node) && !self.types.contains_key(&node)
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
