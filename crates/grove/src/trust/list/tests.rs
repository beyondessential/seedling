use rand::seq::SliceRandom;

use super::*;
use crate::{
    id::MeshId,
    statement::{Confirmation, Departure, DistrustEntry, id_of},
    trust::{
        Choices, Review, ReviewError, Subject,
        review::{Plan, Position},
    },
};

const MESH: MeshId = MeshId::from_bytes([5; 16]);

const CENTRAL: NodeId = node(1);
const FACILITY: NodeId = node(2);
const CLINIC: NodeId = node(3);
const PHONE: NodeId = node(4);
const FRIEND: NodeId = node(5);
const LAPTOP: NodeId = node(6);

const fn node(byte: u8) -> NodeId {
    NodeId::from_bytes([byte; 32])
}

/// What one node holds, and how things stand with it.
#[derive(Clone, Default)]
struct Held {
    list: TrustList,
    standpoint: Standpoint,
    dormant: BTreeSet<NodeId>,
    now: Assessment,
}

impl Held {
    /// A node whose trust starts from itself and these.
    fn by(own: NodeId, node_type: NodeType, roots: &[(NodeId, NodeType)]) -> Self {
        let mut held = Self::default();
        held.standpoint.own.insert(own);
        held.standpoint.roots.insert(own, node_type);
        held.standpoint.roots.extend(roots.iter().copied());
        held.settle();
        held
    }

    fn settle(&mut self) -> Settled {
        let before = self.now.clone();
        let (now, settled) = self
            .list
            .settle(&mut self.standpoint, &self.dormant, &before);
        self.now = now;
        settled
    }

    fn hear(&mut self, signer: NodeId, content: Content) -> StatementId {
        let id = id_of(signer, MESH, &content);
        self.list.insert(id, signer, &content);
        self.settle();
        id
    }

    fn decide(&mut self, entry: StatementId, decision: Decision) {
        self.standpoint.decisions.insert(entry, decision);
        self.settle();
    }

    /// Hear of an entry that an operator then confirms.
    fn confirm(&mut self, signer: NodeId, content: Content) -> StatementId {
        let id = self.hear(signer, content);
        self.decide(id, Decision::Accepted);
        id
    }

    fn trusts(&self, node: NodeId) -> bool {
        self.now.standing(node).trusted().is_some()
    }

    fn state(&self, entry: StatementId) -> Option<EntryState> {
        self.now.state(entry)
    }

    fn plan(
        &self,
        signer: NodeId,
        subject: Subject,
        choices: &Choices,
    ) -> Result<Plan, ReviewError> {
        Position {
            list: &self.list,
            standpoint: &self.standpoint,
            dormant: &self.dormant,
            now: &self.now,
            mesh: MESH,
            signer,
        }
        .plan(subject, choices)
    }

    fn review(&self, signer: NodeId, subject: Subject, choices: &Choices) -> Review {
        self.plan(signer, subject, choices).unwrap().review
    }

    /// Make the change that a review of the same choices shows.
    fn carry_out(&mut self, signer: NodeId, subject: Subject, choices: &Choices) {
        let plan = self.plan(signer, subject, choices).unwrap();
        let decided: Vec<_> = plan
            .contents
            .iter()
            .filter(|content| matches!(content, Content::Distrust(_)))
            .map(|content| id_of(signer, MESH, content))
            .chain(plan.confirms)
            .collect();
        for content in &plan.contents {
            self.list
                .insert(id_of(signer, MESH, content), signer, content);
        }
        for id in decided {
            self.standpoint.decisions.insert(id, Decision::Accepted);
        }
        self.settle();
    }
}

fn approve(node: NodeId, node_type: NodeType, admitted_by: NodeId) -> Content {
    Content::Approval(Approval {
        node,
        node_type,
        admitted_by,
    })
}

fn against(node: NodeId) -> Content {
    against_keeping(node, &[], &[])
}

fn against_keeping(node: NodeId, entries: &[StatementId], approvals: &[StatementId]) -> Content {
    Content::Distrust(DistrustEntry {
        node,
        entries_kept: entries.to_vec(),
        approvals_kept: approvals.to_vec(),
        last_heard: None,
    })
}

fn applied(entry: StatementId) -> Content {
    Content::Confirmation(Confirmation { entry })
}

fn set<T: Ord + Copy>(items: &[T]) -> BTreeSet<T> {
    items.iter().copied().collect()
}

/// Central began the mesh and admitted the facility and the clinic. The
/// facility admitted a phone, which let its holder's friend in.
fn everyone(held: &mut Held) {
    use Content as C;
    let said: [(NodeId, C); 5] = [
        (CENTRAL, approve(CENTRAL, NodeType::HOST_SIGNER, CENTRAL)),
        (CENTRAL, approve(FACILITY, NodeType::HOST_SIGNER, CENTRAL)),
        (CENTRAL, approve(CLINIC, NodeType::HOST_SIGNER, CENTRAL)),
        (FACILITY, approve(PHONE, NodeType::DEVICE_SIGNER, FACILITY)),
        (PHONE, approve(FRIEND, NodeType::DEVICE_MEMBER, PHONE)),
    ];
    for (signer, content) in said {
        held.hear(signer, content);
    }
}

/// The clinic's server, whose operator the tests stand in for.
fn clinic() -> Held {
    let mut held = Held::by(
        CLINIC,
        NodeType::HOST_SIGNER,
        &[(CENTRAL, NodeType::HOST_SIGNER)],
    );
    everyone(&mut held);
    held
}

/// The phone that the facility let in.
fn phone() -> Held {
    let mut held = Held::by(
        PHONE,
        NodeType::DEVICE_SIGNER,
        &[
            (FACILITY, NodeType::HOST_SIGNER),
            (CENTRAL, NodeType::HOST_SIGNER),
        ],
    );
    everyone(&mut held);
    held
}

/// The friend's phone, which only the phone let in.
fn friend() -> Held {
    let mut held = Held::by(
        FRIEND,
        NodeType::DEVICE_MEMBER,
        &[
            (PHONE, NodeType::DEVICE_SIGNER),
            (FACILITY, NodeType::HOST_SIGNER),
            (CENTRAL, NodeType::HOST_SIGNER),
        ],
    );
    everyone(&mut held);
    held
}

// spec: MTRU#trusted-nodes
#[test]
fn trust_follows_approvals_from_the_roots() {
    let held = clinic();
    assert_eq!(
        held.now.trusted(),
        &BTreeMap::from([
            (CENTRAL, NodeType::HOST_SIGNER),
            (FACILITY, NodeType::HOST_SIGNER),
            (CLINIC, NodeType::HOST_SIGNER),
            (PHONE, NodeType::DEVICE_SIGNER),
            (FRIEND, NodeType::DEVICE_MEMBER),
        ])
    );
    assert_eq!(held.now.standing(LAPTOP), Standing::Unknown);
    // A phone that another phone admitted reaches a server it has never met.
    assert!(friend().trusts(CLINIC));
}

// spec: MTRU#trusted-nodes
#[test]
fn two_nodes_that_only_approve_each_other_are_not_trusted() {
    let mut held = clinic();
    held.hear(node(8), approve(node(9), NodeType::HOST_SIGNER, node(8)));
    held.hear(node(9), approve(node(8), NodeType::HOST_SIGNER, node(9)));
    assert!(!held.trusts(node(8)) && !held.trusts(node(9)));
}

// spec: MESH#node-types
#[test]
fn a_node_cannot_say_what_it_is_by_itself() {
    let mut held = clinic();
    held.hear(node(8), approve(node(8), NodeType::HOST_SIGNER, node(8)));
    assert!(!held.trusts(node(8)));
    held.hear(PHONE, approve(PHONE, NodeType::HOST_SIGNER, PHONE));
    assert_eq!(
        held.now.standing(PHONE),
        Standing::Trusted(NodeType::DEVICE_SIGNER)
    );
}

// spec: MESH#node-types
// spec: MTRU#trusted-nodes
#[test]
fn an_approval_counts_only_from_a_signer_that_may_admit_that_type() {
    for (signer, node_type, counts) in [
        (PHONE, NodeType::DEVICE_MEMBER, true),
        (PHONE, NodeType::DEVICE_SIGNER, false),
        (PHONE, NodeType::HOST_MEMBER, false),
        (PHONE, NodeType::HOST_SIGNER, false),
        (FRIEND, NodeType::DEVICE_MEMBER, false),
        (FACILITY, NodeType::DEVICE_SIGNER, true),
        (FACILITY, NodeType::HOST_MEMBER, true),
    ] {
        let mut held = clinic();
        held.hear(signer, approve(LAPTOP, node_type, signer));
        assert_eq!(held.trusts(LAPTOP), counts, "{signer} as {node_type:?}");
    }
}

// spec: MESH#node-types
// spec: MTRU#distrust-entries
#[test]
fn calling_a_server_a_device_does_not_let_a_phone_distrust_it() {
    let mut held = clinic();
    held.hear(PHONE, approve(FACILITY, NodeType::DEVICE_MEMBER, PHONE));
    assert_eq!(
        held.now.standing(FACILITY),
        Standing::Trusted(NodeType::HOST_SIGNER)
    );
    let entry = held.hear(PHONE, against(FACILITY));
    assert!(held.trusts(FACILITY));
    assert_eq!(held.state(entry), None, "nobody is asked about it");
}

// spec: MTRU#distrust-entries
#[test]
fn an_entry_against_a_device_applies_at_once_and_one_against_a_host_waits() {
    let mut held = clinic();
    let phone = held.hear(CENTRAL, against(FRIEND));
    assert_eq!(held.state(phone), Some(EntryState::Applied));
    assert_eq!(held.now.standing(FRIEND), Standing::Distrusted);

    let server = held.hear(CENTRAL, against(FACILITY));
    assert_eq!(held.state(server), Some(EntryState::Pending));
    assert!(held.trusts(FACILITY) && held.trusts(PHONE));

    held.decide(server, Decision::Dismissed);
    assert_eq!(held.state(server), Some(EntryState::Dismissed));
    assert!(held.trusts(FACILITY));

    held.decide(server, Decision::Accepted);
    assert_eq!(held.state(server), Some(EntryState::Applied));
    assert!(!held.trusts(FACILITY));
    assert!(!held.trusts(PHONE), "the facility alone let it in");
}

// spec: MTRU#distrust-entries
#[test]
fn an_entry_by_a_node_never_trusted_is_disregarded() {
    let mut held = clinic();
    let entry = held.hear(node(8), against(PHONE));
    assert_eq!(held.state(entry), None);
    assert!(held.trusts(PHONE));
    // It counts once its signer turns out to be one.
    held.hear(CENTRAL, approve(node(8), NodeType::HOST_SIGNER, CENTRAL));
    assert_eq!(held.state(entry), Some(EntryState::Applied));
}

// spec: MTRU#distrust-entries
// spec: MSHM#statements
#[test]
fn an_entry_against_the_node_itself_changes_nothing_for_it() {
    let mut held = clinic();
    let entry = held.hear(CENTRAL, against(CLINIC));
    assert_eq!(held.state(entry), Some(EntryState::AgainstSelf));
    assert!(held.trusts(CLINIC) && held.trusts(CENTRAL));
}

// spec: MESH#node-types
// spec: MTRU#approvals-by-a-distrusted-signer
#[test]
fn a_distrusted_device_is_not_let_back_in_by_calling_it_a_server() {
    // By a signer that is itself distrusted, before the entry is heard of.
    let mut held = clinic();
    held.hear(FACILITY, approve(FRIEND, NodeType::HOST_SIGNER, PHONE));
    held.confirm(CENTRAL, against(FACILITY));
    held.hear(CENTRAL, approve(FRIEND, NodeType::DEVICE_MEMBER, PHONE));
    assert!(held.trusts(FRIEND));
    held.hear(CENTRAL, against(FRIEND));
    assert!(!held.trusts(FRIEND));

    // By a signer that is trusted, afterwards.
    let mut held = clinic();
    held.hear(CENTRAL, against(FRIEND));
    held.hear(FACILITY, approve(FRIEND, NodeType::HOST_SIGNER, PHONE));
    assert!(!held.trusts(FRIEND));
}

// spec: MTRU#entries-by-a-distrusted-signer
#[test]
fn only_the_listed_entries_of_a_distrusted_signer_stay_in_force() {
    let mut held = clinic();
    held.hear(CENTRAL, approve(LAPTOP, NodeType::DEVICE_MEMBER, CENTRAL));
    held.hear(CENTRAL, approve(FRIEND, NodeType::DEVICE_MEMBER, PHONE));
    let kept = held.hear(PHONE, against(LAPTOP));
    let undone = held.hear(PHONE, against(FRIEND));
    assert!(!held.trusts(LAPTOP) && !held.trusts(FRIEND));

    held.hear(CENTRAL, against_keeping(PHONE, &[kept], &[]));
    assert_eq!(held.state(kept), Some(EntryState::Applied));
    assert_eq!(held.state(undone), Some(EntryState::Disregarded));
    assert!(!held.trusts(LAPTOP) && held.trusts(FRIEND));

    // Nothing its key signs from now on applies either.
    let later = held.hear(PHONE, against_keeping(FRIEND, &[undone], &[]));
    assert_eq!(held.state(later), Some(EntryState::Disregarded));
    assert!(held.trusts(FRIEND));
}

// spec: MTRU#entries-by-a-distrusted-signer
#[test]
fn two_signers_that_distrust_each_other_are_both_distrusted() {
    let mut held = clinic();
    held.hear(CENTRAL, approve(LAPTOP, NodeType::DEVICE_SIGNER, CENTRAL));
    held.hear(PHONE, against(LAPTOP));
    held.hear(LAPTOP, against(PHONE));
    assert!(!held.trusts(LAPTOP) && !held.trusts(PHONE));
    // A third settles it.
    held.hear(CENTRAL, against(PHONE));
    assert!(held.trusts(LAPTOP) && !held.trusts(PHONE));
}

// spec: MTRU#entries-by-a-distrusted-signer
#[test]
fn signers_that_distrust_one_another_in_a_ring_are_all_distrusted() {
    let phones = [node(11), node(12), node(13)];
    let mut held = clinic();
    for phone in phones {
        held.hear(CENTRAL, approve(phone, NodeType::DEVICE_SIGNER, CENTRAL));
    }
    for (nth, phone) in phones.iter().enumerate() {
        held.hear(*phone, against(phones[(nth + 1) % 3]));
    }
    assert!(phones.iter().all(|phone| !held.trusts(*phone)));
}

// spec: MTRU#approvals-by-a-distrusted-signer
#[test]
fn a_distrusted_signers_approvals_count_only_where_every_entry_keeps_them() {
    let mut held = clinic();
    held.hear(PHONE, approve(LAPTOP, NodeType::DEVICE_MEMBER, PHONE));
    let of = |held: &Held, node| {
        held.list
            .approvals_by(PHONE)
            .find(|(_, said)| said.node == node)
            .unwrap()
            .0
    };
    let (friend, laptop) = (of(&held, FRIEND), of(&held, LAPTOP));

    held.hear(CENTRAL, against_keeping(PHONE, &[], &[friend, laptop]));
    assert!(held.trusts(FRIEND) && held.trusts(LAPTOP));
    // Its key can let nobody else in.
    held.hear(PHONE, approve(node(9), NodeType::DEVICE_MEMBER, PHONE));
    assert!(!held.trusts(node(9)));

    held.hear(FACILITY, against_keeping(PHONE, &[], &[friend]));
    assert!(held.trusts(FRIEND) && !held.trusts(LAPTOP));
}

// spec: MTRU#departure
#[test]
fn a_departed_signers_listed_approvals_go_on_counting() {
    let mut held = clinic();
    let listed: Vec<_> = held.list.approvals_by(FACILITY).map(|(id, _)| id).collect();
    held.hear(
        FACILITY,
        Content::Departure(Departure { approvals: listed }),
    );
    assert_eq!(held.now.standing(FACILITY), Standing::Departed);
    assert!(held.trusts(PHONE) && held.trusts(FRIEND));

    held.hear(FACILITY, approve(LAPTOP, NodeType::DEVICE_MEMBER, FACILITY));
    assert!(!held.trusts(LAPTOP));

    // Whoever finds its disk can say again that it left, and add nothing by it.
    let all = held.list.approvals_by(FACILITY).map(|(id, _)| id).collect();
    held.hear(FACILITY, Content::Departure(Departure { approvals: all }));
    assert!(!held.trusts(LAPTOP) && held.trusts(PHONE));
}

// spec: MTRU#distrust-entries
#[test]
fn an_entry_outlives_the_departure_of_its_signer() {
    let mut held = clinic();
    let entry = held.hear(FACILITY, against(FRIEND));
    let approvals = held.list.approvals_by(FACILITY).map(|(id, _)| id).collect();
    held.hear(FACILITY, Content::Departure(Departure { approvals }));
    assert_eq!(held.state(entry), Some(EntryState::Applied));
}

// spec: MTRU#trust-roots
#[test]
fn the_signer_of_an_entry_against_a_root_takes_its_place() {
    // The friend's only way to anyone is through its roots.
    let mut held = friend();
    held.standpoint.roots.remove(&FACILITY);
    held.standpoint.roots.remove(&CENTRAL);
    held.hear(PHONE, approve(CENTRAL, NodeType::HOST_SIGNER, CENTRAL));
    assert!(!held.trusts(CENTRAL), "a phone cannot approve a server");

    let mut held = Held::by(
        FRIEND,
        NodeType::DEVICE_MEMBER,
        &[(FACILITY, NodeType::HOST_SIGNER)],
    );
    held.hear(FACILITY, approve(CENTRAL, NodeType::HOST_SIGNER, CENTRAL));
    held.hear(CENTRAL, approve(CLINIC, NodeType::HOST_SIGNER, CENTRAL));
    assert!(held.trusts(CLINIC));
    let entry = held.hear(CENTRAL, against(FACILITY));
    assert_eq!(held.state(entry), Some(EntryState::Pending));
    held.hear(CLINIC, applied(entry));
    assert!(
        !held.trusts(FACILITY),
        "the only root is the one concerned, so any other host will do"
    );
    assert!(held.trusts(CENTRAL) && held.trusts(CLINIC));

    // A second signer that the distrusted one had approved gains nothing.
    held.hear(FACILITY, approve(node(9), NodeType::HOST_SIGNER, FACILITY));
    held.hear(node(9), against(FACILITY));
    assert!(!held.trusts(node(9)));
    assert!(!held.standpoint.roots.contains_key(&node(9)));
}

// spec: MTRU#distrust-entries
#[test]
fn a_device_waits_for_a_host_among_its_roots_to_have_applied_an_entry() {
    let mut held = phone();
    let entry = held.hear(CLINIC, against(FACILITY));
    held.hear(CLINIC, applied(entry));
    assert!(
        held.trusts(FACILITY),
        "central is a root and has not said so"
    );

    let mut waiting = held.clone();
    waiting.hear(CENTRAL, applied(entry));
    assert!(!waiting.trusts(FACILITY));

    // With that root gone for good, the clinic's word is enough.
    held.dormant.insert(CENTRAL);
    held.settle();
    assert!(!held.trusts(FACILITY));
}

// spec: MTRU#distrust-entries
#[test]
fn a_host_does_not_go_by_the_word_of_another() {
    let mut held = clinic();
    let entry = held.hear(CENTRAL, against(FACILITY));
    held.hear(CENTRAL, applied(entry));
    assert_eq!(held.state(entry), Some(EntryState::Pending));
    assert_eq!(held.list.confirmed_by(entry).collect::<Vec<_>>(), [CENTRAL]);
}

// spec: MTRU#distrust-entries
#[test]
fn a_second_entry_asks_an_operator_only_where_it_undoes_a_choice() {
    let first = |held: &mut Held| {
        let phone = held.list.approvals_by(FACILITY).next().unwrap().0;
        let friend = held.hear(FACILITY, against(FRIEND));
        // The operator kept the phone, and undid what the facility did to the
        // friend.
        held.confirm(CENTRAL, against_keeping(FACILITY, &[], &[phone]));
        assert!(held.trusts(PHONE) && held.trusts(FRIEND));
        (phone, friend)
    };

    let mut held = clinic();
    let (phone, _) = first(&mut held);
    let agrees = held.hear(PHONE, against(node(9)));
    assert_eq!(held.state(agrees), None);
    held.hear(CENTRAL, approve(node(8), NodeType::HOST_SIGNER, CENTRAL));
    let same = held.hear(node(8), against_keeping(FACILITY, &[], &[phone]));
    assert_eq!(held.state(same), Some(EntryState::Applied));

    let mut held = clinic();
    first(&mut held);
    held.hear(CENTRAL, approve(node(8), NodeType::HOST_SIGNER, CENTRAL));
    let cuts_off = held.hear(node(8), against(FACILITY));
    assert_eq!(held.state(cuts_off), Some(EntryState::Pending));
    assert!(held.trusts(PHONE));

    let mut held = clinic();
    let (phone, friend) = first(&mut held);
    held.hear(CENTRAL, approve(node(8), NodeType::HOST_SIGNER, CENTRAL));
    let revives = held.hear(node(8), against_keeping(FACILITY, &[friend], &[phone]));
    assert_eq!(held.state(revives), Some(EntryState::Pending));
    assert!(held.trusts(FRIEND));
}

// spec: MTRU#distrust-entries
#[test]
fn an_operators_own_entry_can_settle_a_pending_one() {
    let mut held = clinic();
    let pending = held.hear(CENTRAL, against(FACILITY));
    assert_eq!(held.state(pending), Some(EntryState::Pending));
    held.confirm(CLINIC, against(FACILITY));
    assert_eq!(held.state(pending), Some(EntryState::Applied));
}

// spec: MWIR#distrust-entries
// spec: MTRU#devices-not-heard-from-for-a-year
#[test]
fn an_entry_against_a_silent_device_lapses_when_it_is_heard_from() {
    let number = |sequence| AnnouncementNumber {
        counter: 1,
        sequence,
    };
    let silent = |node, last| {
        Content::Distrust(DistrustEntry {
            node,
            entries_kept: vec![],
            approvals_kept: vec![],
            last_heard: Some(number(last)),
        })
    };
    let mut held = clinic();
    held.standpoint.heard.insert(FRIEND, number(3));
    let entry = held.hear(CENTRAL, silent(FRIEND, 3));
    assert!(!held.trusts(FRIEND));

    held.standpoint.heard.insert(FRIEND, number(4));
    held.settle();
    assert!(held.trusts(FRIEND));
    assert_eq!(held.state(entry), None);

    let server = held.hear(CENTRAL, silent(FACILITY, 3));
    assert_eq!(held.state(server), None, "it is only for devices");
}

// spec: MTRU#nodes-let-in-by-a-distrusted-signer
// spec: MSHM#reviewing-a-removal
#[test]
fn a_review_shows_everyone_a_signer_let_in_however_deep() {
    let mut held = clinic();
    // The clinic met the friend, and approved it in its turn.
    held.hear(CLINIC, approve(FRIEND, NodeType::DEVICE_MEMBER, PHONE));
    let undone = held.hear(FACILITY, against(LAPTOP));
    assert_eq!(held.state(undone), None);
    held.hear(CENTRAL, approve(LAPTOP, NodeType::DEVICE_MEMBER, CENTRAL));

    let review = held.review(CLINIC, Subject::Node(FACILITY), &Choices::default());
    assert_eq!(review.node, FACILITY);
    let shown: Vec<_> = review
        .let_in
        .iter()
        .map(|node| {
            (
                node.node,
                node.trusted_after,
                node.may_keep,
                node.may_approve,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [(PHONE, false, true, true), (FRIEND, true, false, false)]
    );
    assert_eq!(review.let_in[1].through, [CLINIC]);
    assert_eq!(
        review.entries,
        [crate::trust::EntryOutcome {
            entry: undone,
            node: LAPTOP,
            signer: FACILITY,
            in_force_now: true,
            in_force_after: true,
        }]
    );
}

// spec: MSHM#distrusting-a-node
#[test]
fn a_change_comes_to_what_its_review_showed() {
    let choices = [
        Choices::default(),
        Choices {
            keep: set(&[PHONE]),
            ..Choices::default()
        },
        Choices {
            approve: set(&[PHONE]),
            ..Choices::default()
        },
        Choices {
            approve: set(&[PHONE]),
            also_distrust: set(&[FRIEND]),
            ..Choices::default()
        },
    ];
    let trusted = [[false, false], [true, true], [true, true], [true, false]];
    for (choices, expected) in choices.iter().zip(trusted) {
        let mut held = clinic();
        let subject = Subject::Node(FACILITY);
        let review = held.review(CLINIC, subject, choices);
        let shown: Vec<_> = review
            .let_in
            .iter()
            .map(|node| node.trusted_after)
            .collect();
        assert_eq!(shown, expected, "{choices:?}");
        held.carry_out(CLINIC, subject, choices);
        assert_eq!([held.trusts(PHONE), held.trusts(FRIEND)], expected);
        assert!(!held.trusts(FACILITY));
    }
}

// spec: MSHM#confirming-and-dismissing
#[test]
fn confirming_an_entry_shows_what_its_signer_kept() {
    let mut held = clinic();
    let phone = held.list.approvals_by(FACILITY).next().unwrap().0;
    let entry = held.hear(CENTRAL, against_keeping(FACILITY, &[], &[phone]));
    let subject = Subject::Entry(entry);
    let review = held.review(CLINIC, subject, &Choices::default());
    let of_phone = &review.let_in[0];
    assert!(of_phone.kept && !of_phone.may_keep && of_phone.trusted_after);

    let keeping = Choices {
        keep: set(&[PHONE]),
        ..Choices::default()
    };
    assert!(matches!(
        held.plan(CLINIC, subject, &keeping),
        Err(ReviewError::NotOursToKeep)
    ));
    held.carry_out(CLINIC, subject, &Choices::default());
    assert_eq!(held.state(entry), Some(EntryState::Applied));
    assert!(matches!(
        held.plan(CLINIC, subject, &Choices::default()),
        Err(ReviewError::NotAwaiting { .. })
    ));
}

// spec: MSHM#reviewing-a-removal
#[test]
fn a_choice_that_the_review_does_not_hold_is_refused() {
    let mut held = clinic();
    held.hear(CENTRAL, approve(LAPTOP, NodeType::DEVICE_MEMBER, CENTRAL));
    let entry = held.hear(FACILITY, against(LAPTOP));
    let other = held.hear(CENTRAL, against(FRIEND));
    let refused = |held: &Held, subject, choices| held.plan(CLINIC, subject, &choices).unwrap_err();
    let none = Choices::default;
    let subject = Subject::Node(FACILITY);

    for choices in [
        Choices {
            keep: set(&[LAPTOP]),
            ..none()
        },
        Choices {
            approve: set(&[LAPTOP]),
            ..none()
        },
        Choices {
            also_distrust: set(&[LAPTOP]),
            ..none()
        },
    ] {
        assert!(matches!(
            refused(&held, subject, choices),
            ReviewError::NotLetIn { .. }
        ));
    }
    let undo_another = Choices {
        undo: set(&[other]),
        ..none()
    };
    assert!(matches!(
        refused(&held, subject, undo_another),
        ReviewError::NotAnEntry { .. }
    ));
    let both = Choices {
        keep: set(&[PHONE]),
        approve: set(&[PHONE]),
        ..none()
    };
    assert!(matches!(
        refused(&held, subject, both),
        ReviewError::ChosenTwice { .. }
    ));
    let not_its_own = Choices {
        keep: set(&[FRIEND]),
        ..none()
    };
    assert!(matches!(
        refused(&held, subject, not_its_own),
        ReviewError::NothingToKeep { .. }
    ));
    let distrusted = Choices {
        approve: set(&[FRIEND]),
        ..none()
    };
    assert!(matches!(
        refused(&held, subject, distrusted),
        ReviewError::MayNotApprove { .. }
    ));

    let keeps = held.hear(CENTRAL, against_keeping(FACILITY, &[entry], &[]));
    let undo = || Choices {
        undo: set(&[entry]),
        ..none()
    };
    assert!(held.plan(CLINIC, subject, &undo()).is_ok());
    assert!(matches!(
        refused(&held, Subject::Entry(keeps), undo()),
        ReviewError::KeptInForce { .. }
    ));

    assert!(matches!(
        refused(&held, Subject::Node(CLINIC), none()),
        ReviewError::Itself { .. }
    ));
    assert!(matches!(
        refused(&held, Subject::Node(node(9)), none()),
        ReviewError::UnknownNode { .. }
    ));
    assert!(matches!(
        phone().plan(PHONE, Subject::Node(CLINIC), &none()),
        Err(ReviewError::MayNotDistrust { .. })
    ));
}

/// Statements by and about eight nodes, some servers and some phones.
fn at_random() -> Vec<(NodeId, Content)> {
    use rand::RngExt;
    let mut rng = rand::rng();
    let mut made: Vec<(NodeId, Content)> = Vec::new();
    let any = |rng: &mut rand::rngs::ThreadRng| node(rng.random_range(1..=8));
    for _ in 0..30 {
        let (signer, about) = (any(&mut rng), any(&mut rng));
        let listed = |rng: &mut rand::rngs::ThreadRng, made: &[(NodeId, Content)]| {
            made.iter()
                .filter(|(by, _)| *by == about)
                .filter(|_| rng.random_bool(0.5))
                .map(|(by, content)| id_of(*by, MESH, content))
                .collect::<Vec<_>>()
        };
        let content = match rng.random_range(0..10) {
            0..6 => approve(
                about,
                NodeType {
                    host: about < node(5),
                    signer: about < node(7),
                },
                any(&mut rng),
            ),
            6..9 => {
                let kept = listed(&mut rng, &made);
                against_keeping(about, &kept, &kept)
            }
            _ => {
                let approvals = listed(&mut rng, &made);
                Content::Departure(Departure { approvals })
            }
        };
        made.push((signer, content));
    }
    made
}

// Entries against the roots are left out, since which signer takes the place
// of a root goes by who was trusted when the entry arrived.
// spec: MTRU#trusted-nodes
// spec: MTRU#passing-on-the-lists
#[test]
fn the_order_statements_arrive_in_makes_no_difference() {
    let mut rng = rand::rng();
    for _ in 0..300 {
        let mut made = at_random();
        made.retain(|(_, content)| match content {
            Content::Distrust(said) => said.node != CENTRAL && said.node != CLINIC,
            _ => true,
        });
        let hear_all = |made: &[(NodeId, Content)]| {
            let mut held = Held::by(
                CLINIC,
                NodeType::HOST_SIGNER,
                &[(CENTRAL, NodeType::HOST_SIGNER)],
            );
            // An operator who confirms everything, ahead of hearing of it.
            for (signer, content) in made {
                if matches!(content, Content::Distrust(_)) {
                    let id = id_of(*signer, MESH, content);
                    held.standpoint.decisions.insert(id, Decision::Accepted);
                }
            }
            for (signer, content) in made {
                held.hear(*signer, content.clone());
            }
            (held.now.trusted().clone(), held.now.states().clone())
        };
        let first = hear_all(&made);
        for _ in 0..3 {
            made.shuffle(&mut rng);
            assert_eq!(hear_all(&made), first, "{made:#?}");
        }
    }
}

// spec: MTRU#entries-by-a-distrusted-signer
// spec: MTRU#approvals-by-a-distrusted-signer
#[test]
fn nothing_a_distrusted_key_signs_later_lets_anyone_in_or_removes_anyone() {
    for _ in 0..300 {
        let mut held = clinic();
        for (signer, content) in at_random() {
            // The key of central is not one that is stolen, and nobody has
            // reason to distrust it.
            if !matches!(&content, Content::Distrust(said) if said.node == CENTRAL) {
                held.hear(signer, content);
            }
        }
        held.confirm(CENTRAL, against(PHONE));
        if held.now.standing(PHONE) != Standing::Distrusted {
            continue;
        }
        let before = held.now.trusted().clone();
        for (_, content) in at_random() {
            // An entry by a signer that it calls into being does count, as
            // things stand.
            if !matches!(&content, Content::Approval(said) if said.node_type.signer) {
                held.hear(PHONE, content);
            }
        }
        let after = held.now.trusted();
        for node in [CENTRAL, FACILITY, CLINIC, FRIEND, LAPTOP, node(7), node(8)] {
            assert_eq!(before.get(&node), after.get(&node), "{node}");
        }
    }
}
