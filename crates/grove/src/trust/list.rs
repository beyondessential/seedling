use std::collections::{BTreeMap, BTreeSet, btree_map};

use super::{NodeType, Standing};
use crate::{
    id::{NodeId, StatementId},
    statement::{AnnouncementNumber, Approval, Content},
};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) signer: NodeId,
    pub(crate) node: NodeId,
    pub(crate) entries_kept: BTreeSet<StatementId>,
    pub(crate) approvals_kept: BTreeSet<StatementId>,
    pub(crate) last_heard: Option<AnnouncementNumber>,
}

/// Every trust statement a node holds that it can act on.
#[derive(Clone, Debug, Default)]
pub(crate) struct TrustList {
    approvals: BTreeMap<StatementId, (NodeId, Approval)>,
    approvals_by: BTreeMap<NodeId, BTreeSet<StatementId>>,
    entries: BTreeMap<StatementId, Entry>,
    departures: BTreeMap<StatementId, (NodeId, BTreeSet<StatementId>)>,
    /// Who has applied each entry, by their own word.
    confirmations: BTreeMap<StatementId, (NodeId, StatementId)>,
}

/// What an operator, or the node by itself, has decided of a distrust entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Accepted,
    Dismissed,
}

/// What a node judges the statements from: who it is, where its trust starts,
/// and what has been decided on it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Standpoint {
    /// The node's own identities.
    pub(crate) own: BTreeSet<NodeId>,
    /// Every trust root the node has had, with the type each was known to be
    /// of. One that is distrusted stays here, and is a root no longer for as
    /// long as an entry against it is applied.
    // spec: MTRU#trust-roots
    pub(crate) roots: BTreeMap<NodeId, NodeType>,
    pub(crate) decisions: BTreeMap<StatementId, Decision>,
    /// The latest announcement heard from each node.
    pub(crate) heard: BTreeMap<NodeId, AnnouncementNumber>,
}

/// What becomes of a distrust entry on this node.
// spec: MSHM#statements
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntryState {
    /// It waits for an operator, or on a device for a host to have applied it.
    Pending,
    Applied,
    Dismissed,
    AgainstSelf,
    /// Its signer is distrusted, and nothing keeps it in force.
    Disregarded,
}

/// Whom a node trusts, and what follows from each distrust entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Assessment {
    /// Every node that would be trusted were there no distrust entries,
    /// departed ones among them.
    known: BTreeMap<NodeId, NodeType>,
    trusted: BTreeMap<NodeId, NodeType>,
    departed: BTreeSet<NodeId>,
    /// The entries applied against each node.
    against: BTreeMap<NodeId, BTreeSet<StatementId>>,
    states: BTreeMap<StatementId, EntryState>,
    /// The approvals that count.
    counting: BTreeSet<StatementId>,
}

/// The nodes that trust reaches, ahead of leaving out those distrusted or
/// departed.
struct Reached {
    types: BTreeMap<NodeId, NodeType>,
    counting: BTreeSet<StatementId>,
}

/// Which approvals to count of a signer that an entry is applied against.
#[derive(Clone, Copy)]
enum ByDistrusted {
    /// All of them, for whom there would be reason to trust without the entry.
    All,
    Kept,
}

type Against = BTreeMap<NodeId, BTreeSet<StatementId>>;

impl TrustList {
    /// Add a statement, and say whether it was one of those that trust is
    /// worked out from.
    pub(crate) fn insert(&mut self, id: StatementId, signer: NodeId, content: &Content) -> bool {
        match content {
            Content::Approval(said) => {
                self.approvals.insert(id, (signer, *said));
                self.approvals_by.entry(signer).or_default().insert(id);
            }
            Content::Distrust(said) => {
                self.entries.insert(
                    id,
                    Entry {
                        signer,
                        node: said.node,
                        entries_kept: said.entries_kept.iter().copied().collect(),
                        approvals_kept: said.approvals_kept.iter().copied().collect(),
                        last_heard: said.last_heard,
                    },
                );
            }
            Content::Departure(said) => {
                self.departures
                    .insert(id, (signer, said.approvals.iter().copied().collect()));
            }
            Content::Confirmation(said) => {
                self.confirmations.insert(id, (signer, said.entry));
            }
            Content::MeshKey(_)
            | Content::Secret(_)
            | Content::Announcement(_)
            | Content::SecretEnding(_)
            | Content::Unknown => return false,
        }
        true
    }

    pub(crate) fn remove(&mut self, id: StatementId) {
        if let Some((signer, _)) = self.approvals.remove(&id)
            && let btree_map::Entry::Occupied(mut held) = self.approvals_by.entry(signer)
        {
            held.get_mut().remove(&id);
            if held.get().is_empty() {
                held.remove();
            }
        }
        self.entries.remove(&id);
        self.departures.remove(&id);
        self.confirmations.remove(&id);
    }

    pub(crate) fn entry(&self, id: StatementId) -> Option<&Entry> {
        self.entries.get(&id)
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (StatementId, &Entry)> {
        self.entries.iter().map(|(id, entry)| (*id, entry))
    }

    pub(crate) fn approvals_by(
        &self,
        signer: NodeId,
    ) -> impl Iterator<Item = (StatementId, Approval)> {
        self.approvals_by
            .get(&signer)
            .into_iter()
            .flatten()
            .filter_map(|id| Some((*id, self.approvals.get(id)?.1)))
    }

    pub(crate) fn approvals(&self) -> impl Iterator<Item = (StatementId, NodeId, Approval)> {
        self.approvals
            .iter()
            .map(|(id, (signer, said))| (*id, *signer, *said))
    }

    /// The nodes that say they have applied an entry.
    pub(crate) fn confirmed_by(&self, entry: StatementId) -> impl Iterator<Item = NodeId> {
        self.confirmations
            .values()
            .filter(move |(_, confirmed)| *confirmed == entry)
            .map(|(signer, _)| *signer)
    }

    /// Follow approvals out from every trust root there has been.
    // spec: MTRU#trusted-nodes
    fn reach(&self, standpoint: &Standpoint, against: &Against, by: ByDistrusted) -> Reached {
        // A node that signed several departures keeps only what each lists.
        let mut departed: BTreeMap<NodeId, Vec<&BTreeSet<StatementId>>> = BTreeMap::new();
        for (node, listed) in self.departures.values() {
            departed.entry(*node).or_default().push(listed);
        }

        let mut types = standpoint.roots.clone();
        let mut counting = BTreeSet::new();
        let mut queue: Vec<_> = types.keys().copied().collect();
        while let Some(signer) = queue.pop() {
            let signer_type = types[&signer];
            for (id, said) in self.approvals_by(signer) {
                // spec: MESH#node-types
                // What a node says of itself adds nothing: that of a root was
                // taken when it became one, and that of any other never counts.
                if said.node == signer {
                    if standpoint.roots.contains_key(&signer) && said.admitted_by == signer {
                        counting.insert(id);
                    }
                    continue;
                }
                // spec: MTRU#departure
                // spec: MTRU#approvals-by-a-distrusted-signer
                // The entries against a signer decide which of its approvals
                // count, whatever its key says afterwards of having left.
                let kept = match (against.get(&signer), by) {
                    (Some(_), ByDistrusted::All) => true,
                    (Some(entries), ByDistrusted::Kept) => entries
                        .iter()
                        .filter_map(|entry| self.entries.get(entry))
                        .all(|entry| entry.approvals_kept.contains(&id)),
                    (None, _) => departed
                        .get(&signer)
                        .is_none_or(|lists| lists.iter().all(|listed| listed.contains(&id))),
                };
                if !kept || !signer_type.may_admit(said.node_type) || !counting.insert(id) {
                    continue;
                }
                let before = types.get(&said.node).copied();
                let after = before.map_or(said.node_type, |before| before.and(said.node_type));
                if before != Some(after) {
                    types.insert(said.node, after);
                    queue.push(said.node);
                }
            }
        }
        Reached { types, counting }
    }

    /// Whether an entry is one that some node may act on at all.
    // spec: MTRU#distrust-entries
    fn is_valid(
        &self,
        entry: &Entry,
        standpoint: &Standpoint,
        types: &BTreeMap<NodeId, NodeType>,
    ) -> bool {
        let (Some(signer), Some(node)) = (types.get(&entry.signer), types.get(&entry.node)) else {
            return false;
        };
        // spec: MWIR#distrust-entries
        let outlived = entry.last_heard.is_some_and(|last| {
            node.host
                || standpoint
                    .heard
                    .get(&entry.node)
                    .is_some_and(|heard| *heard > last)
        });
        signer.may_distrust(*node) && !outlived
    }

    /// Of `candidates`, the entries that stay in force once each is judged by
    /// the entries against its own signer.
    // spec: MTRU#entries-by-a-distrusted-signer
    fn in_force(&self, candidates: &BTreeSet<StatementId>) -> BTreeSet<StatementId> {
        let against = |applied: &BTreeSet<StatementId>| {
            let mut against: BTreeMap<NodeId, Vec<&Entry>> = BTreeMap::new();
            for entry in applied.iter().filter_map(|id| self.entries.get(id)) {
                against.entry(entry.node).or_default().push(entry);
            }
            against
        };
        let judge = |applied: &BTreeSet<StatementId>| -> BTreeSet<StatementId> {
            let against = against(applied);
            candidates
                .iter()
                .copied()
                .filter(|id| {
                    let entry = &self.entries[id];
                    let Some(over) = against.get(&entry.signer) else {
                        return true;
                    };
                    over.iter().any(|over| over.entries_kept.contains(id))
                        || over.iter().all(|over| over.signer == entry.node)
                })
                .collect()
        };

        let mut seen = vec![candidates.clone()];
        loop {
            let next = judge(&seen[seen.len() - 1]);
            match seen.iter().position(|earlier| *earlier == next) {
                Some(at) if at + 1 == seen.len() => return next,
                // Signers that distrust each other in a ring of an odd number
                // have no answer that holds still. Whatever is in force at some
                // point of the ring is applied, so that none of them is
                // trusted until another signer settles it.
                Some(at) => return seen[at..].iter().flatten().copied().collect(),
                None => seen.push(next),
            }
        }
    }

    /// The type to take each node to be of: by the approvals of it that count,
    /// and where none does, by what would count were there no distrust entries.
    ///
    /// Going by the latter alone would let the key of a distrusted signer call a
    /// distrusted device a server, and so take away the entry against it.
    // spec: MESH#node-types
    fn types(&self, standpoint: &Standpoint, against: &Against) -> BTreeMap<NodeId, NodeType> {
        let mut types = self.reach(standpoint, against, ByDistrusted::All).types;
        types.extend(self.reach(standpoint, against, ByDistrusted::Kept).types);
        types
    }

    fn against(&self, applied: &BTreeSet<StatementId>) -> Against {
        let mut against = Against::new();
        for id in applied {
            against
                .entry(self.entries[id].node)
                .or_default()
                .insert(*id);
        }
        against
    }

    /// The entries some node may act on, and those applied here.
    fn judge(
        &self,
        standpoint: &Standpoint,
        types: &BTreeMap<NodeId, NodeType>,
    ) -> (BTreeSet<StatementId>, BTreeSet<StatementId>) {
        let valid: BTreeSet<_> = self
            .entries()
            .filter(|(_, entry)| self.is_valid(entry, standpoint, types))
            .map(|(id, _)| id)
            .collect();
        let candidates = valid
            .iter()
            .copied()
            .filter(|id| {
                let entry = &self.entries[id];
                !standpoint.own.contains(&entry.node)
                    // spec: MTRU#distrust-entries
                    && (!types[&entry.node].host
                        || standpoint.decisions.get(id) == Some(&Decision::Accepted))
            })
            .collect();
        let applied = self.in_force(&candidates);
        (valid, applied)
    }

    pub(crate) fn assess(&self, standpoint: &Standpoint) -> Assessment {
        // Which entries apply goes by the types of nodes, and those by which
        // entries apply, so this goes round until neither changes. Should they
        // never settle, every entry applied along the way is.
        let mut seen = vec![self.judge(standpoint, &self.types(standpoint, &Against::new()))];
        let (valid, applied) = loop {
            let against = self.against(&seen[seen.len() - 1].1);
            let next = self.judge(standpoint, &self.types(standpoint, &against));
            match seen.iter().position(|earlier| *earlier == next) {
                Some(at) => {
                    let mut all = next;
                    for (valid, applied) in seen.drain(at..) {
                        all.0.extend(valid);
                        all.1.extend(applied);
                    }
                    break all;
                }
                None => seen.push(next),
            }
        };
        let against = self.against(&applied);
        let Reached { types, counting } = self.reach(standpoint, &against, ByDistrusted::Kept);
        let known = self.types(standpoint, &against);
        let departed: BTreeSet<_> = self.departures.values().map(|(node, _)| *node).collect();
        let trusted = types
            .into_iter()
            .filter(|(node, _)| {
                standpoint.own.contains(node)
                    || !against.contains_key(node) && !departed.contains(node)
            })
            .collect();

        let mut assessment = Assessment {
            known,
            trusted,
            departed,
            against,
            states: BTreeMap::new(),
            counting,
        };
        assessment.states = valid
            .into_iter()
            .map(|id| {
                let state = if applied.contains(&id) {
                    EntryState::Applied
                } else if standpoint.own.contains(&self.entries[&id].node) {
                    EntryState::AgainstSelf
                } else if !assessment.would_be_in_force(self, id) {
                    EntryState::Disregarded
                } else if standpoint.decisions.get(&id) == Some(&Decision::Dismissed) {
                    EntryState::Dismissed
                } else {
                    EntryState::Pending
                };
                (id, state)
            })
            .collect();
        assessment
    }
}

impl Assessment {
    pub(crate) fn standing(&self, node: NodeId) -> Standing {
        if let Some(node_type) = self.trusted.get(&node) {
            Standing::Trusted(*node_type)
        } else if self.against.contains_key(&node) {
            Standing::Distrusted
        } else if self.departed.contains(&node) {
            Standing::Departed
        } else {
            Standing::Unknown
        }
    }

    pub(crate) fn trusted(&self) -> &BTreeMap<NodeId, NodeType> {
        &self.trusted
    }

    /// The type of any node that there would be reason to trust but for a
    /// distrust entry or its departure.
    pub(crate) fn known_type(&self, node: NodeId) -> Option<NodeType> {
        self.known.get(&node).copied()
    }

    pub(crate) fn known(&self) -> &BTreeMap<NodeId, NodeType> {
        &self.known
    }

    pub(crate) fn states(&self) -> &BTreeMap<StatementId, EntryState> {
        &self.states
    }

    pub(crate) fn state(&self, entry: StatementId) -> Option<EntryState> {
        self.states.get(&entry).copied()
    }

    /// The entries applied against a node.
    pub(crate) fn applied_against(&self, node: NodeId) -> impl Iterator<Item = StatementId> {
        self.against.get(&node).into_iter().flatten().copied()
    }

    pub(crate) fn counts(&self, approval: StatementId) -> bool {
        self.counting.contains(&approval)
    }

    /// Whether the entries applied against the signer of an entry leave it in
    /// force.
    // spec: MTRU#entries-by-a-distrusted-signer
    fn would_be_in_force(&self, list: &TrustList, id: StatementId) -> bool {
        let entry = &list.entries[&id];
        let over: Vec<_> = self
            .applied_against(entry.signer)
            .filter_map(|over| list.entries.get(&over))
            .collect();
        over.is_empty()
            || over.iter().any(|over| over.entries_kept.contains(&id))
            || over.iter().all(|over| over.signer == entry.node)
    }
}

/// What a node came to by itself on judging the statements it holds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Settled {
    pub(crate) accepted: Vec<StatementId>,
    pub(crate) new_roots: Vec<(NodeId, NodeType)>,
}

impl TrustList {
    /// Assess, first deciding whatever a node decides without asking anyone,
    /// and add it to the standpoint.
    ///
    /// `dormant` are the nodes not heard from for long, and `before` is how
    /// things stood ahead of the latest change.
    pub(crate) fn settle(
        &self,
        standpoint: &mut Standpoint,
        dormant: &BTreeSet<NodeId>,
        before: &Assessment,
    ) -> (Assessment, Settled) {
        let mut settled = Settled::default();
        let mut assessment = self.assess(standpoint);
        loop {
            let roots = self.roots_gained(standpoint, before, &assessment);
            if !roots.is_empty() {
                standpoint.roots.extend(roots.iter().copied());
                settled.new_roots.extend(roots);
                assessment = self.assess(standpoint);
                continue;
            }
            let next = assessment
                .states
                .iter()
                .filter(|(_, state)| **state == EntryState::Pending)
                .map(|(id, _)| *id)
                .find(|id| self.settles_itself(*id, standpoint, dormant, &assessment));
            let Some(id) = next else {
                // Once applied, an entry against a device stays so even where
                // some signer goes on to call the device a server.
                for (id, state) in &assessment.states {
                    if *state == EntryState::Applied
                        && standpoint.decisions.insert(*id, Decision::Accepted)
                            != Some(Decision::Accepted)
                    {
                        settled.accepted.push(*id);
                    }
                }
                return (assessment, settled);
            };
            standpoint.decisions.insert(id, Decision::Accepted);
            settled.accepted.push(id);
            assessment = self.assess(standpoint);
        }
    }

    /// The signers that take the place of a trust root as an entry of theirs
    /// against it is first applied.
    // spec: MTRU#trust-roots
    fn roots_gained(
        &self,
        standpoint: &Standpoint,
        before: &Assessment,
        now: &Assessment,
    ) -> Vec<(NodeId, NodeType)> {
        standpoint
            .roots
            .keys()
            .flat_map(|root| {
                now.applied_against(*root)
                    .filter(|id| before.state(*id) != Some(EntryState::Applied))
            })
            .filter_map(|id| {
                let signer = self.entries.get(&id)?.signer;
                // It was trusted until the entry was applied, whether that was
                // known before or only learnt along with the entry.
                let was = before.standing(signer).trusted().or_else(|| {
                    before
                        .known_type(signer)
                        .is_none()
                        .then(|| now.known_type(signer))
                        .flatten()
                        .filter(|_| {
                            before
                                .applied_against(self.entries[&id].node)
                                .next()
                                .is_none()
                        })
                })?;
                (!standpoint.roots.contains_key(&signer)).then_some((signer, was))
            })
            .collect()
    }

    /// Whether a pending entry is to be applied with nobody asked.
    fn settles_itself(
        &self,
        id: StatementId,
        standpoint: &Standpoint,
        dormant: &BTreeSet<NodeId>,
        now: &Assessment,
    ) -> bool {
        let entry = &self.entries[&id];
        let is_host = standpoint
            .own
            .iter()
            .any(|own| now.trusted.get(own).is_some_and(|own| own.host));
        if is_host {
            // spec: MTRU#distrust-entries
            // One more entry against a node already distrusted is applied
            // unless it undoes some of what the operator chose.
            if now.applied_against(entry.node).next().is_none() {
                return false;
            }
            let mut with = standpoint.clone();
            with.decisions.insert(id, Decision::Accepted);
            let after = self.assess(&with);
            let revives = self
                .entries()
                .filter(|(_, other)| other.signer == entry.node)
                .any(|(other, _)| {
                    after.state(other) == Some(EntryState::Applied)
                        && now.state(other) != Some(EntryState::Applied)
                });
            let cuts_off = self
                .approvals_by(entry.node)
                .any(|(approval, _)| now.counts(approval) && !after.counts(approval));
            return !revives && !cuts_off;
        }

        // spec: MTRU#distrust-entries
        // A device goes by the word of a host among its trust roots, or of any
        // other where it has no such root left.
        let is_other_host = |node: &NodeId| {
            *node != entry.node && now.trusted.get(node).is_some_and(|other| other.host)
        };
        let roots: Vec<_> = standpoint
            .roots
            .keys()
            .filter(|root| is_other_host(root) && !dormant.contains(root))
            .collect();
        self.confirmed_by(id)
            .any(|signer| is_other_host(&signer) && (roots.is_empty() || roots.contains(&&signer)))
    }

    /// The nodes that `signer` admitted, or that one it had admitted did,
    /// however many admissions deep.
    // spec: MTRU#nodes-let-in-by-a-distrusted-signer
    pub(crate) fn let_in(&self, signer: NodeId, known: &Assessment) -> BTreeSet<NodeId> {
        let mut admitted: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
        for (_, by, said) in self.approvals() {
            // An approval by a node that never had reason to be trusted says
            // nothing of who admitted whom.
            if known.known_type(by).is_some() && said.admitted_by != said.node {
                admitted
                    .entry(said.admitted_by)
                    .or_default()
                    .insert(said.node);
            }
        }
        let mut found = BTreeSet::new();
        let mut queue = vec![signer];
        while let Some(from) = queue.pop() {
            for node in admitted.get(&from).into_iter().flatten() {
                if *node != signer && found.insert(*node) {
                    queue.push(*node);
                }
            }
        }
        found
    }

    /// Who admitted a node, by the word of the one that did where that is held.
    // spec: MTRU#approvals
    pub(crate) fn admitted_by(&self, node: NodeId, known: &Assessment) -> Option<NodeId> {
        self.approvals()
            .filter(|(_, by, said)| said.node == node && known.known_type(*by).is_some())
            .max_by_key(|(id, by, said)| (*by == said.admitted_by, *id))
            .map(|(_, _, said)| said.admitted_by)
            .filter(|by| *by != node)
    }
}

#[cfg(test)]
mod tests;
