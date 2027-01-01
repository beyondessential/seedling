use rand::{RngExt, seq::SliceRandom};

use super::*;
use crate::{
    statement::UnreadAdmission,
    testing::admits,
    trust::{Choices, Dropped, LetIn, Position, Review, ReviewError},
};

const CENTRAL: NodeId = node(1);
const FACILITY: NodeId = node(2);
const CLINIC: NodeId = node(3);
const PHONE: NodeId = node(4);
const FRIEND: NodeId = node(5);
const LAPTOP: NodeId = node(6);

const fn node(byte: u8) -> NodeId {
    NodeId::from_bytes([byte; 32])
}

fn statement(number: u64) -> StatementId {
    let mut id = [0; StatementId::LEN];
    id[..8].copy_from_slice(&number.to_be_bytes());
    StatementId::from_bytes(id)
}

fn removes(node: NodeId, node_type: impl Into<GivenType>, reason: Option<Reason>) -> Membership {
    Membership {
        removes: vec![Removal {
            reason,
            ..Removal::new(node, node_type)
        }],
        ..Membership::default()
    }
}

type Said = (StatementId, NodeId, Membership);

/// Everything anyone has signed, which each node hears of some of.
#[derive(Default)]
struct Mesh(Vec<Said>);

/// One node, and what it holds.
#[derive(Clone)]
struct Server {
    me: NodeId,
    statements: Statements,
    view: View,
}

impl Mesh {
    /// Hosts that have all admitted one another, and heard so.
    fn of(hosts: &[NodeId]) -> (Self, Vec<Server>) {
        let mut mesh = Self::default();
        for host in hosts {
            for other in hosts.iter().filter(|other| *other != host) {
                mesh.sign(*host, admits(*other, NodeType::HOST_SIGNER));
            }
        }
        let mut servers: Vec<_> = hosts.iter().map(|host| Server::new(*host)).collect();
        for server in &mut servers {
            mesh.tell(server);
        }
        (mesh, servers)
    }

    fn sign(&mut self, signer: NodeId, said: Membership) -> StatementId {
        let id = statement(self.0.len() as u64 + 1);
        self.0.push((id, signer, said));
        id
    }

    fn tell_one(&mut self, server: &mut Server, said: Said) {
        if server.statements.get(said.0).is_some() {
            return;
        }
        let me = server.me;
        let mut sign = |said: &Membership| self.sign(me, said.clone());
        server
            .statements
            .hear([said], me, &mut server.view, &mut sign);
        assert_eq!(server.view, server.statements.seen_by(me));
    }

    /// Have a server hear everything signed so far, and what it signs in turn.
    fn tell(&mut self, server: &mut Server) {
        let mut next = 0;
        while let Some(said) = self.0.get(next).cloned() {
            self.tell_one(server, said);
            next += 1;
        }
    }

    /// Have a server's own operator remove a node.
    fn remove(
        &mut self,
        server: &mut Server,
        node: NodeId,
        choices: &Choices,
    ) -> Result<(StatementId, Review), ReviewError> {
        let plan = server.plan(node, choices)?;
        let mut last = None;
        for said in plan.said {
            let id = self.sign(server.me, said.clone());
            server.statements.insert(id, server.me, said);
            last = Some(id);
        }
        let id = last.expect("a removal is signed");
        server.view = server.statements.seen_by(server.me);
        Ok((id, plan.review))
    }
}

impl Server {
    fn new(me: NodeId) -> Self {
        let statements = Statements::default();
        Self {
            me,
            view: statements.seen_by(me),
            statements,
        }
    }

    fn plan(
        &self,
        node: NodeId,
        choices: &Choices,
    ) -> Result<crate::trust::review::Plan, ReviewError> {
        Position {
            statements: &self.statements,
            view: &self.view,
            own: &[self.me],
        }
        .plan(node, choices)
    }

    /// Hear these together and one by one, which are to come to the same, and
    /// give what it signs.
    fn hear_at_once_or_not(&mut self, heard: Vec<Said>) -> Vec<Membership> {
        let mut apart = self.clone();
        let one_by_one = heard.iter().map(|said| vec![said.clone()]).collect();
        let expected = apart.hear_in(one_by_one);
        let signed = self.hear_in(vec![heard]);
        assert_eq!(signed, expected);
        assert_eq!(self.view, apart.view);
        assert_eq!(self.view, self.statements.seen_by(self.me));
        signed
    }

    fn hear_in(&mut self, batches: Vec<Vec<Said>>) -> Vec<Membership> {
        let mut signed = Vec::new();
        let mut sign = |said: &Membership| {
            signed.push(said.clone());
            statement(1_000 + signed.len() as u64)
        };
        for heard in batches {
            self.statements
                .hear(heard, self.me, &mut self.view, &mut sign);
        }
        signed
    }

    fn trusts(&self, node: NodeId) -> bool {
        self.view.standing(node).trusted().is_some()
    }

    fn others(&self) -> Vec<NodeId> {
        let trusted = self.view.trusted.keys().copied();
        trusted.filter(|node| *node != self.me).collect()
    }
}

fn retired() -> Choices {
    Choices {
        reason: Some(Reason::Retired),
        ..Choices::default()
    }
}

fn revoked(keep: &[NodeId], undo: &[NodeId]) -> Choices {
    Choices {
        reason: Some(Reason::Revoked),
        keep: keep.iter().copied().collect(),
        undo: undo.iter().copied().collect(),
    }
}

/// The rules as `layers.als` has them, on sets of nodes that are the bits of a
/// number. Each name is that of the function it is taken from.
mod model {
    /// The nodes of each type, and the node that signs, admits and removes.
    pub(super) struct Nodes {
        pub(super) hosts: u8,
        pub(super) signers: u8,
    }

    #[derive(Clone, Copy, Debug)]
    pub(super) struct Statement {
        pub(super) by: u8,
        pub(super) admits: u8,
        pub(super) removes: u8,
    }

    fn admits(s: &[Statement]) -> u8 {
        s.iter().fold(0, |all, x| all | x.admits)
    }

    fn removes(s: &[Statement]) -> u8 {
        s.iter().fold(0, |all, x| all | x.removes)
    }

    fn by(s: &[Statement], who: u8) -> Vec<Statement> {
        s.iter().filter(|x| x.by & who != 0).copied().collect()
    }

    fn left(s: &[Statement]) -> u8 {
        s.iter().fold(0, |all, x| all | (x.by & x.removes))
    }

    impl Nodes {
        fn hosts(&self, r: u8, s: &[Statement]) -> u8 {
            let own_removals = removes(&by(s, r));
            let mut hosts = r;
            loop {
                let words = by(s, hosts & (self.hosts & self.signers | r));
                let let_in = admits(&words) & self.hosts & !((own_removals | left(s)) & !r);
                if hosts | let_in == hosts {
                    return hosts;
                }
                hosts |= let_in;
            }
        }

        fn words(&self, r: u8, s: &[Statement]) -> Vec<Statement> {
            by(s, self.hosts(r, s) & (self.hosts & self.signers | r))
        }

        fn signers(&self, r: u8, s: &[Statement]) -> u8 {
            let words = self.words(r, s);
            admits(&words) & !self.hosts & self.signers & !removes(&words) & !left(s)
        }

        fn members(&self, r: u8, s: &[Statement]) -> u8 {
            let all_words = by(
                s,
                self.hosts(r, s) & (self.hosts & self.signers | r) | self.signers(r, s),
            );
            admits(&all_words) & !(self.hosts | self.signers) & !removes(&all_words) & !left(s)
        }

        pub(super) fn trusted(&self, r: u8, s: &[Statement]) -> u8 {
            self.hosts(r, s) | self.signers(r, s) | self.members(r, s)
        }
    }
}

// spec: MTRU#trusted-nodes
#[test]
fn the_same_nodes_are_trusted_as_in_the_model_in_whatever_order_statements_come() {
    let mut rng = rand::rng();
    for _ in 0..20_000 {
        let nodes = model::Nodes {
            hosts: rng.random(),
            signers: rng.random(),
        };
        let node_type = |bit: u8| NodeType {
            host: nodes.hosts & 1 << bit != 0,
            signer: nodes.signers & 1 << bit != 0,
        };
        // Few enough nodes that statements are often about the same ones.
        let among = rng.random_range(2..=8);
        let some = |rng: &mut rand::rngs::ThreadRng| {
            (0..among).fold(0u8, |set, bit| set | u8::from(rng.random_bool(0.25)) << bit)
        };
        let mut said: Vec<_> = (0..rng.random_range(0..=8))
            .map(|_| model::Statement {
                by: 1 << rng.random_range(0..among),
                admits: some(&mut rng),
                removes: some(&mut rng) & some(&mut rng),
            })
            .collect();

        for _ in 0..2 {
            said.shuffle(&mut rng);
            let mut statements = Statements::default();
            for (number, said) in said.iter().enumerate() {
                let bits = |set: u8| (0..8u8).filter(move |bit| set & 1 << bit != 0);
                statements.insert(
                    statement(number as u64),
                    node(said.by.trailing_zeros() as u8),
                    Membership {
                        admits: bits(said.admits)
                            .map(|bit| Admission::new(node(bit), node_type(bit)))
                            .collect(),
                        removes: bits(said.removes)
                            .map(|bit| Removal::new(node(bit), node_type(bit)))
                            .collect(),
                        ..Membership::default()
                    },
                );
            }
            for me in 0..among {
                let trusted = statements.seen_by(node(me)).trusted;
                let trusted = trusted
                    .keys()
                    .fold(0u8, |set, node| set | 1 << node.as_bytes()[0]);
                assert_eq!(
                    trusted,
                    nodes.trusted(1 << me, &said),
                    "as seen by {me}, of hosts {:#b} and signers {:#b}, {said:?}",
                    nodes.hosts,
                    nodes.signers,
                );
            }
        }
    }
}

/// What the specification in `Spreading.tla` calls `Kept` and `StaysOut`, for
/// this code and in runs longer than a model checker can follow.
// spec: MTRU#taking-over
#[test]
fn nobody_loses_trust_whom_nobody_meant_to_remove_and_nobody_removed_returns() {
    let mut rng = rand::rng();
    let hosts = [CENTRAL, FACILITY, CLINIC];
    let devices = [
        (node(11), NodeType::DEVICE_SIGNER),
        (node(12), NodeType::DEVICE_SIGNER),
        (node(13), NodeType::DEVICE_MEMBER),
        (node(14), NodeType::DEVICE_MEMBER),
        (node(15), NodeType::DEVICE_MEMBER),
    ];
    for _ in 0..500 {
        let (mut mesh, mut servers) = Mesh::of(&hosts);
        let mut meant = BTreeSet::new();
        let mut gone = BTreeSet::new();
        for _ in 0..30 {
            let before: Vec<_> = servers.iter().map(|server| server.view.clone()).collect();
            let at = rng.random_range(0..servers.len());
            let me = servers[at].me;
            let (device, node_type) = devices[rng.random_range(0..devices.len())];
            match rng.random_range(0..10) {
                0..=1 if !gone.contains(&me) && !meant.contains(&device) => {
                    let phones = [me, node(11), node(12)];
                    let by = phones[rng.random_range(0..phones.len())];
                    let may = servers[at].view.standing(by).trusted();
                    if by != device && may.is_some_and(|by| by.may_admit(node_type)) {
                        let id = mesh.sign(by, admits(device, node_type));
                        let said = mesh.0.iter().find(|said| said.0 == id).unwrap().clone();
                        mesh.tell_one(&mut servers[at], said);
                    }
                }
                2 if !gone.contains(&me) => {
                    let others = servers[at].others();
                    let Some(other) = others.get(rng.random_range(0..=others.len())) else {
                        continue;
                    };
                    let signer = servers[at].view.trusted[other].signer;
                    let choices = if signer {
                        retired()
                    } else {
                        Choices::default()
                    };
                    mesh.remove(&mut servers[at], *other, &choices).unwrap();
                    meant.insert(*other);
                    gone.insert(*other);
                }
                3 if !gone.contains(&me) && rng.random_bool(0.3) => {
                    let id = mesh.sign(me, Membership::departure(me, NodeType::HOST_SIGNER));
                    let said = mesh.0.iter().find(|said| said.0 == id).unwrap().clone();
                    mesh.tell_one(&mut servers[at], said);
                    meant.insert(me);
                    gone.insert(me);
                }
                _ => {
                    // From another server, which may be gone.
                    let from = rng.random_range(0..servers.len());
                    let held: Vec<_> = mesh
                        .0
                        .iter()
                        .filter(|said| {
                            servers[from].statements.get(said.0).is_some()
                                && servers[at].statements.get(said.0).is_none()
                        })
                        .cloned()
                        .collect();
                    if let Some(said) = held.get(rng.random_range(0..=held.len())) {
                        mesh.tell_one(&mut servers[at], said.clone());
                    }
                }
            }
            for (server, before) in servers.iter().zip(&before) {
                if gone.contains(&server.me) {
                    continue;
                }
                for node in before.trusted.keys() {
                    assert!(
                        server.trusts(*node) || meant.contains(node),
                        "{} lost {node} after {:#?}",
                        server.me,
                        mesh.0
                    );
                }
                for node in before.removed.keys() {
                    assert!(!server.trusts(*node), "{node} came back to {}", server.me);
                }
            }
        }
    }
}

// spec: MTRU#trusted-nodes
#[test]
fn two_nodes_that_only_admit_each_other_are_not_trusted() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL]);
    mesh.sign(PHONE, admits(FRIEND, NodeType::DEVICE_SIGNER));
    mesh.sign(FRIEND, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.tell(&mut servers[0]);
    assert!(servers[0].others().is_empty());
}

// spec: MTRU#trusted-nodes
#[test]
fn a_device_signer_removes_neither_a_server_nor_another_signer_whatever_it_calls_them() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(CENTRAL, admits(FRIEND, NodeType::DEVICE_SIGNER));
    mesh.sign(FRIEND, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    for target in [FACILITY, FRIEND] {
        for node_type in [NodeType::DEVICE_MEMBER, NodeType::HOST_SIGNER] {
            mesh.sign(PHONE, removes(target, node_type, Some(Reason::Retired)));
        }
    }
    let server = &mut servers[0];
    mesh.tell(server);
    assert!(
        [FACILITY, FRIEND, LAPTOP]
            .iter()
            .all(|node| server.trusts(*node))
    );
    assert!(server.view.unconfirmed.is_empty());

    mesh.sign(PHONE, removes(LAPTOP, NodeType::DEVICE_MEMBER, None));
    mesh.tell(server);
    assert_eq!(server.view.standing(LAPTOP), Standing::Removed);
}

// spec: MTRU#removing-a-host-node
#[test]
fn a_removal_of_a_server_waits_at_every_other() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let (removal, _) = mesh.remove(&mut servers[0], CLINIC, &retired()).unwrap();
    assert!(!servers[0].trusts(CLINIC));

    let facility = &mut servers[1];
    mesh.tell(facility);
    assert!(facility.trusts(CLINIC));
    let waiting = &facility.view.unconfirmed[&CLINIC];
    assert_eq!(waiting[0].statement, removal);

    mesh.remove(facility, CLINIC, &retired()).unwrap();
    assert!(!facility.trusts(CLINIC) && facility.view.unconfirmed.is_empty());

    // The one being removed is told of it, and nothing is asked of it.
    let clinic = &mut servers[2];
    mesh.tell(clinic);
    assert_eq!(clinic.view.unconfirmed[&CLINIC].len(), 2);
}

// spec: MTRU#taking-over
#[test]
fn a_retired_phones_holder_cuts_nobody_off_and_what_is_signed_later_counts_for_nothing() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(PHONE, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(PHONE, admits(FRIEND, NodeType::DEVICE_MEMBER));
    mesh.sign(PHONE, removes(FRIEND, NodeType::DEVICE_MEMBER, None));
    // What it had no right to do.
    mesh.sign(PHONE, admits(CLINIC, NodeType::HOST_SIGNER));
    mesh.tell(&mut servers[0]);
    mesh.tell(&mut servers[1]);
    // Only the other server has heard of this one yet.
    let tablet = node(7);
    let late = mesh.sign(PHONE, admits(tablet, NodeType::DEVICE_MEMBER));
    let late = mesh.0.iter().find(|said| said.0 == late).unwrap().clone();
    mesh.tell_one(&mut servers[1], late);

    let (removal, _) = mesh.remove(&mut servers[0], PHONE, &retired()).unwrap();
    let said = servers[0].statements.get(removal).unwrap();
    assert_eq!(
        said.admits,
        [Admission::new(LAPTOP, NodeType::DEVICE_MEMBER)]
    );
    assert_eq!(said.removes.len(), 2);

    mesh.tell(&mut servers[1]);
    mesh.tell(&mut servers[0]);
    mesh.sign(PHONE, removes(LAPTOP, NodeType::DEVICE_MEMBER, None));
    mesh.sign(PHONE, admits(node(8), NodeType::DEVICE_MEMBER));
    for server in &mut servers {
        mesh.tell(server);
        assert_eq!(server.view.standing(PHONE), Standing::Removed);
        assert_eq!(server.view.standing(FRIEND), Standing::Removed);
        assert!(server.trusts(LAPTOP) && server.trusts(tablet));
        assert!(!server.trusts(CLINIC) && !server.trusts(node(8)));
    }
}

// spec: MTRU#departure
#[test]
fn a_server_that_leaves_takes_nobody_with_it_wherever_it_was_let_in_from() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(FACILITY, admits(CLINIC, NodeType::HOST_SIGNER));
    mesh.sign(FACILITY, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(PHONE, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    let central = &mut servers[0];
    mesh.tell(central);
    mesh.sign(
        FACILITY,
        Membership::departure(FACILITY, NodeType::HOST_SIGNER),
    );
    mesh.tell(central);
    assert_eq!(central.view.standing(FACILITY), Standing::Departed);
    assert_eq!(central.others(), [CLINIC, PHONE, LAPTOP]);
}

// spec: MTRU#taking-over
#[test]
fn a_server_put_back_to_a_snapshot_takes_over_again_once_its_own_word_comes_back() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(FACILITY, admits(CLINIC, NodeType::HOST_SIGNER));
    let central = &mut servers[0];
    mesh.tell(central);
    let mut restored = central.clone();
    mesh.remove(central, FACILITY, &retired()).unwrap();

    // Something it had not heard of when it was first removed.
    mesh.sign(FACILITY, admits(PHONE, NodeType::DEVICE_SIGNER));
    let phone = mesh.0.last().unwrap().clone();
    mesh.tell_one(&mut restored, phone);
    assert!(restored.trusts(FACILITY) && restored.trusts(PHONE));
    mesh.tell(&mut restored);
    assert_eq!(restored.view.standing(FACILITY), Standing::Removed);
    assert!(restored.trusts(CLINIC) && restored.trusts(PHONE));
}

// spec: MTRU#revoking-a-signer
#[test]
fn only_what_was_kept_of_a_revoked_signer_counts_and_a_signer_not_kept_goes_with_it() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let tablet = node(7);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(FACILITY, admits(FRIEND, NodeType::DEVICE_SIGNER));
    mesh.sign(FACILITY, admits(CLINIC, NodeType::HOST_SIGNER));
    mesh.sign(FRIEND, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(FRIEND, admits(tablet, NodeType::DEVICE_MEMBER));
    mesh.sign(FRIEND, removes(tablet, NodeType::DEVICE_MEMBER, None));
    let central = &mut servers[0];
    mesh.tell(central);

    let review = central.plan(FACILITY, &revoked(&[], &[])).unwrap().review;
    let let_in = |node, admitted_by, kept| LetIn {
        node,
        admitted_by,
        kept,
    };
    assert_eq!(
        review.admitted,
        [
            let_in(CLINIC, FACILITY, false),
            let_in(FRIEND, FACILITY, false),
            let_in(LAPTOP, FRIEND, false),
        ]
    );
    let dropped = |undone| Dropped {
        node: tablet,
        removed_by: FRIEND,
        undone,
        trusted_after: undone,
    };
    assert_eq!(review.removed, [dropped(false)]);

    let keeps_signer = central.plan(FACILITY, &revoked(&[FRIEND], &[])).unwrap();
    assert!(
        keeps_signer.review.removed.is_empty(),
        "it is still gone by"
    );

    let choices = revoked(&[CLINIC, LAPTOP], &[tablet]);
    let (id, review) = mesh.remove(central, FACILITY, &choices).unwrap();
    assert_eq!(review.removed, [dropped(true)]);
    assert_eq!(central.others(), [CLINIC, PHONE, LAPTOP, tablet]);
    let removes = &central.statements.get(id).unwrap().removes;
    let reasons: Vec<_> = removes
        .iter()
        .map(|gone| (gone.node, gone.reason))
        .collect();
    let both = [FRIEND, FACILITY].map(|node| (node, Some(Reason::Revoked)));
    assert_eq!(reasons, both);

    // Another host's operator starts from the same choices.
    let mut other = Server::new(CLINIC);
    mesh.sign(CLINIC, admits(CENTRAL, NodeType::HOST_SIGNER));
    for said in mesh.0.clone() {
        mesh.tell_one(&mut other, said);
    }
    let position = Position {
        statements: &other.statements,
        view: &other.view,
        own: &[CLINIC],
    };
    assert_eq!(
        position.starting_choices(FACILITY, id, |_| false),
        Some(revoked(&[CENTRAL, PHONE, LAPTOP, tablet], &[]))
    );
}

/// Have a server hear what was signed after the first `from` a statement at a time,
/// and never come to trust a node that it didn't before.
fn hears_in_parts(mesh: &mut Mesh, server: &Server, from: usize) {
    let mut server = server.clone();
    let before = server.others();
    let parts = mesh.0[from..].to_vec();
    assert!(parts.len() > 1);
    for (nth, said) in parts.into_iter().enumerate() {
        mesh.tell_one(&mut server, said);
        let mut trusted = server.others().into_iter();
        let anew = trusted.find(|node| !before.contains(node));
        assert_eq!(anew, None, "after the first {}", nth + 1);
    }
}

// spec: MTRU#revoking-a-signer
// spec: MTRU#taking-over
#[test]
fn nobody_is_trusted_anew_by_whoever_has_only_some_of_what_revokes_a_signer() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    mesh.sign(CLINIC, admits(PHONE, NodeType::DEVICE_SIGNER));
    for device in (100..170).map(node) {
        mesh.sign(CLINIC, admits(device, NodeType::DEVICE_MEMBER));
    }
    for device in [LAPTOP, node(200)] {
        mesh.sign(CENTRAL, admits(device, NodeType::DEVICE_MEMBER));
        mesh.sign(PHONE, removes(device, NodeType::DEVICE_MEMBER, None));
    }
    for server in &mut servers {
        mesh.tell(server);
    }
    let before = mesh.0.len();
    let choices = revoked(&[FACILITY], &[]);
    mesh.remove(&mut servers[0], CLINIC, &choices).unwrap();
    assert!(!servers[0].trusts(PHONE) && !servers[0].trusts(LAPTOP));
    hears_in_parts(&mut mesh, &servers[1], before);
}

// spec: MTRU#taking-over
#[test]
fn nobody_is_trusted_anew_by_whoever_has_only_some_of_what_takes_over() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    for device in (100..170).map(node) {
        mesh.sign(CENTRAL, admits(device, NodeType::DEVICE_MEMBER));
        mesh.sign(PHONE, removes(device, NodeType::DEVICE_MEMBER, None));
    }
    for server in &mut servers {
        mesh.tell(server);
    }
    // One has yet to hear that the phone was revoked, and by whom.
    let behind = servers[1].clone();
    mesh.remove(&mut servers[2], PHONE, &revoked(&[], &[]))
        .unwrap();
    mesh.tell(&mut servers[0]);
    mesh.tell(&mut servers[1]);
    let before = mesh.0.len();
    mesh.remove(&mut servers[0], CLINIC, &retired()).unwrap();
    assert!(!servers[0].trusts(PHONE) && !servers[0].trusts(node(169)));
    for server in [&servers[1], &behind] {
        hears_in_parts(&mut mesh, server, before);
    }
}

// spec: MSHM#listing-removals
#[test]
fn an_operator_who_confirms_starts_from_what_the_first_one_chose() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    mesh.sign(CLINIC, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(CLINIC, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(CLINIC, admits(FRIEND, NodeType::DEVICE_MEMBER));
    mesh.sign(CLINIC, removes(FRIEND, NodeType::DEVICE_MEMBER, None));
    for server in &mut servers {
        mesh.tell(server);
    }
    let mut choices = revoked(&[FACILITY, PHONE], &[FRIEND]);
    let (id, _) = mesh.remove(&mut servers[0], CLINIC, &choices).unwrap();
    let facility = &mut servers[1];
    mesh.tell(facility);
    let position = Position {
        statements: &facility.statements,
        view: &facility.view,
        own: &[FACILITY],
    };
    // Each host counts among those the other keeps, and never itself.
    choices.keep = BTreeSet::from([CENTRAL, PHONE]);
    assert_eq!(
        position.starting_choices(CLINIC, id, |_| false),
        Some(choices)
    );
}

// spec: MSHM#listing-removals
// spec: MTRU#removing-a-host-node
#[test]
fn what_the_first_one_chose_is_found_in_every_statement_that_it_took() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let (let_in, dropped) = ((100..170).map(node), (170..240).map(node));
    for device in let_in.clone().chain(dropped.clone()) {
        mesh.sign(CLINIC, admits(device, NodeType::DEVICE_MEMBER));
    }
    for device in dropped {
        mesh.sign(CLINIC, removes(device, NodeType::DEVICE_MEMBER, None));
    }
    for server in &mut servers {
        mesh.tell(server);
    }
    let before = mesh.0.len();
    let choices = revoked(&[FACILITY, node(101)], &[node(171)]);
    let (id, _) = mesh.remove(&mut servers[0], CLINIC, &choices).unwrap();
    assert_eq!(mesh.0.len(), before + 3);
    let facility = &mut servers[1];
    mesh.tell(facility);
    let position = Position {
        statements: &facility.statements,
        view: &facility.view,
        own: &[FACILITY],
    };
    let expected = revoked(&[CENTRAL, node(101)], &[node(171)]);
    assert_eq!(
        position.starting_choices(CLINIC, id, |_| false),
        Some(expected)
    );
}

// spec: MSHM#listing-removals
// spec: MTRU#removing-a-host-node
#[test]
fn a_host_stays_to_start_from_where_its_removal_has_been_dismissed() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let kept = node(20);
    mesh.sign(CLINIC, admits(kept, NodeType::HOST_SIGNER));
    mesh.sign(CLINIC, admits(PHONE, NodeType::DEVICE_MEMBER));
    for server in &mut servers {
        mesh.tell(server);
    }
    let central = &mut servers[0];
    mesh.remove(central, kept, &retired()).unwrap();
    mesh.remove(central, PHONE, &Choices::default()).unwrap();
    let choices = revoked(&[FACILITY], &[]);
    let (id, _) = mesh.remove(central, CLINIC, &choices).unwrap();

    let facility = &mut servers[1];
    mesh.tell(facility);
    assert!(facility.trusts(kept) && !facility.trusts(PHONE));
    let position = Position {
        statements: &facility.statements,
        view: &facility.view,
        own: &[FACILITY],
    };
    for (is_dismissed, keep) in [(false, vec![CENTRAL]), (true, vec![CENTRAL, kept])] {
        let is_dismissed = |node| is_dismissed && node == kept;
        assert_eq!(
            position.starting_choices(CLINIC, id, is_dismissed),
            Some(revoked(&keep, &[]))
        );
    }
}

// spec: MSHM#reviewing-a-removal
#[test]
fn a_removal_that_makes_no_sense_is_refused() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(CENTRAL, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    let central = &mut servers[0];
    mesh.tell(central);
    let refused = |central: &Server, node, choices: Choices| {
        central
            .plan(node, &choices)
            .map(|plan| plan.review)
            .unwrap_err()
    };
    let plain = Choices::default;
    use ReviewError::*;
    assert_eq!(refused(central, CENTRAL, plain()), Itself { node: CENTRAL });
    assert_eq!(
        refused(central, CLINIC, plain()),
        UnknownNode { node: CLINIC }
    );
    assert_eq!(refused(central, PHONE, plain()), NoReason { node: PHONE });
    assert_eq!(
        refused(central, LAPTOP, retired()),
        NeedlessReason { node: LAPTOP }
    );
    let keeps_other = revoked(&[LAPTOP], &[]);
    assert_eq!(
        refused(central, PHONE, keeps_other),
        NoSuchChoice { node: LAPTOP }
    );
    let undoes_other = revoked(&[], &[LAPTOP]);
    assert_eq!(
        refused(central, PHONE, undoes_other),
        NoSuchChoice { node: LAPTOP }
    );

    mesh.remove(central, LAPTOP, &plain()).unwrap();
    assert_eq!(refused(central, LAPTOP, plain()), Gone { node: LAPTOP });
}

// spec: MWIR#membership-statements
#[test]
fn a_node_given_two_types_is_a_signer_and_a_host_before_a_device() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    mesh.sign(CENTRAL, admits(CLINIC, NodeType::HOST_MEMBER));
    mesh.sign(FACILITY, admits(CLINIC, NodeType::HOST_SIGNER));
    mesh.sign(FACILITY, admits(CLINIC, NodeType::DEVICE_SIGNER));
    mesh.sign(CLINIC, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_MEMBER));
    mesh.tell(&mut servers[0]);
    let view = &servers[0].view;
    assert_eq!(view.trusted[&CLINIC], NodeType::HOST_SIGNER);
    assert_eq!(view.trusted[&PHONE], NodeType::DEVICE_SIGNER);
}

// spec: MJN#canopy-nodes
#[test]
fn a_mesh_is_of_the_environment_that_a_trusted_host_gives() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL]);
    let environment = Environment::from_bytes(b"production");
    let given = |node| Membership {
        environment: environment.clone(),
        ..admits(node, NodeType::DEVICE_MEMBER)
    };
    mesh.sign(FACILITY, given(LAPTOP));
    mesh.tell(&mut servers[0]);
    assert!(servers[0].view.environments.is_empty());
    mesh.sign(CENTRAL, admits(FACILITY, NodeType::HOST_SIGNER));
    mesh.tell(&mut servers[0]);
    let given = &servers[0].view.environments;
    assert_eq!(given.get(&FACILITY), environment.as_ref());
}

// spec: MWIR#kept-membership-statements
#[test]
fn a_node_is_vouched_for_whether_or_not_it_was_removed() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL]);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(
        CENTRAL,
        removes(PHONE, NodeType::DEVICE_SIGNER, Some(Reason::Revoked)),
    );
    mesh.sign(PHONE, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(FRIEND, admits(node(9), NodeType::DEVICE_MEMBER));
    mesh.tell(&mut servers[0]);
    let vouched = servers[0].statements.vouched_for(CENTRAL, &[]);
    assert_eq!(
        vouched.trusted.keys().copied().collect::<Vec<_>>(),
        [CENTRAL, PHONE, LAPTOP]
    );
}

// spec: MWIR#kept-membership-statements
#[test]
fn whom_a_node_would_vouch_for_is_never_out_of_date() {
    let nodes = [CENTRAL, FACILITY, CLINIC, PHONE, FRIEND, LAPTOP];
    let types = [
        NodeType::HOST_SIGNER,
        NodeType::DEVICE_SIGNER,
        NodeType::DEVICE_MEMBER,
    ];
    let mut rng = rand::rng();
    let any = |rng: &mut rand::rngs::ThreadRng| {
        let [signer, pick] = [(); 2].map(|()| nodes[rng.random_range(0..nodes.len())]);
        let node_type = types[rng.random_range(0..types.len())];
        let said = match rng.random_range(0..6) {
            0 => admits_unread(pick, node_type.number()),
            1 => admits_unread(pick, 9),
            2 => removes(pick, node_type, None),
            _ => admits(pick, node_type),
        };
        (signer, said)
    };
    let (mut changed, mut found_again) = (0, 0);
    for _ in 0..200 {
        let mut statements = Statements::default();
        let mut held = BTreeMap::new();
        let mut before = None;
        for number in 0..30 {
            let gone = held.keys().copied().nth(rng.random_range(0..20));
            match gone {
                Some(gone) => {
                    held.remove(&gone);
                    statements.remove(gone);
                }
                None => {
                    let (signer, said) = any(&mut rng);
                    held.insert(statement(number), (signer, said.clone()));
                    statements.insert(statement(number), signer, said);
                }
            }
            let mut anew = Statements::default();
            for (id, (signer, said)) in &held {
                anew.insert(*id, *signer, said.clone());
            }
            for me in [CENTRAL, FACILITY, CENTRAL] {
                let new: Vec<_> = (0..rng.random_range(0..3)).map(|_| any(&mut rng)).collect();
                let new = new.iter().zip(100..);
                let new = new.map(|((signer, said), number)| (statement(number), *signer, said));
                let new: Vec<_> = new.collect();
                let mut with_new = anew.clone();
                for (id, signer, said) in &new {
                    with_new.insert(*id, *signer, (*said).clone());
                }
                // Both ways round, as either can leave what the other goes by.
                WORKED_OUT.set(0);
                let found = [&[], &new[..], &[]].map(|new| statements.vouched_for(me, new));
                found_again += usize::from(WORKED_OUT.get() == 0);
                let [anew, with_new] = [&anew, &with_new].map(|all| all.vouched_by(me));
                assert_eq!(
                    found.each_ref().map(|found| &**found),
                    [&anew, &with_new, &anew]
                );
            }
            let now = statements.vouched_for(CENTRAL, &[]);
            changed += usize::from(before.replace(now.clone()).is_some_and(|was| was != now));
        }
    }
    assert!(changed > 200);
    assert!(found_again > 200, "what was found is used again");
}

// spec: MTRU#trusted-nodes
// spec: MTRU#taking-over
#[test]
fn what_is_heard_at_once_comes_to_what_it_would_one_by_one() {
    let unread = node(21);
    let devices = [
        (PHONE, NodeType::DEVICE_SIGNER),
        (FRIEND, NodeType::DEVICE_SIGNER),
        (LAPTOP, NodeType::DEVICE_MEMBER),
    ];
    let signers = [CENTRAL, FACILITY, CLINIC, PHONE, FRIEND, LAPTOP, unread];
    let mut rng = rand::rng();
    for _ in 0..1_000 {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        mesh.sign(CLINIC, admits_unread(unread, 9));
        for _ in 0..rng.random_range(1..12) {
            let by = signers[rng.random_range(0..signers.len())];
            let (device, node_type) = devices[rng.random_range(0..devices.len())];
            let any_type = NodeType::NUMBERED[rng.random_range(0..4)];
            let any = signers[rng.random_range(0..signers.len())];
            let reason = [Reason::Retired, Reason::Revoked][rng.random_range(0..2)];
            let reason = node_type.signer.then_some(reason);
            mesh.sign(
                by,
                match rng.random_range(0..7) {
                    0 => admits(device, node_type),
                    1 => removes(device, node_type, reason),
                    2 => Membership {
                        admits: admits(LAPTOP, NodeType::DEVICE_MEMBER).admits,
                        ..removes(PHONE, NodeType::DEVICE_SIGNER, Some(Reason::Retired))
                    },
                    3 => admits(any, any_type),
                    4 => removes(any, any_type, reason),
                    5 => Membership {
                        admits: admits(device, node_type).admits,
                        ..removes(any, any_type, reason)
                    },
                    _ => Membership::departure(by, NodeType::DEVICE_SIGNER),
                },
            );
        }
        let server = &mut servers[0];
        let held = &server.statements;
        let heard = mesh.0.into_iter();
        let heard = heard.filter(|(id, ..)| held.get(*id).is_none());
        // Those that remove nothing are taken in first when they come together.
        let (removing, admitting): (Vec<_>, Vec<_>) =
            heard.partition(|(_, _, said)| !said.removes.is_empty());
        server.hear_at_once_or_not(admitting.into_iter().chain(removing).collect());
    }
}

/// A stolen phone can have let in any number of nodes, each of which can say that it leaves.
// spec: MTRU#departure
#[test]
fn many_members_that_leave_have_trust_worked_out_no_more_than_few_do() {
    let leave = |count: u8| {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
        let central = &mut servers[0];
        let members = (100..100 + count).map(node);
        for member in members.clone() {
            mesh.sign(CENTRAL, admits(member, NodeType::DEVICE_MEMBER));
        }
        mesh.tell(central);
        let held = mesh.0.len();
        for member in members.clone() {
            mesh.sign(
                member,
                Membership::departure(member, NodeType::DEVICE_MEMBER),
            );
        }
        WORKED_OUT.set(0);
        central.hear_in(vec![mesh.0.split_off(held)]);
        let worked_out = WORKED_OUT.get();
        assert_eq!(central.others(), [FACILITY]);
        worked_out
    };
    assert_eq!(leave(20), leave(2));
}

/// A host put back to a snapshot hears what it had said itself.
// spec: MTRU#taking-over
#[test]
fn a_signer_that_is_trusted_again_and_then_retired_at_once_is_taken_over_from() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let central = &mut servers[0];
    let phone = |reason| removes(PHONE, NodeType::DEVICE_SIGNER, Some(reason));
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(PHONE, admits(LAPTOP, NodeType::DEVICE_MEMBER));
    mesh.sign(FACILITY, phone(Reason::Revoked));
    mesh.tell(central);
    assert_eq!(central.view.standing(PHONE), Standing::Removed);

    let held = mesh.0.len();
    let removes_host = removes(FACILITY, NodeType::HOST_SIGNER, Some(Reason::Revoked));
    mesh.sign(CENTRAL, removes_host);
    mesh.sign(CLINIC, phone(Reason::Retired));
    let signed = central.hear_at_once_or_not(mesh.0.split_off(held));
    assert_eq!(signed, [admits(LAPTOP, NodeType::DEVICE_MEMBER)]);
    assert!(central.trusts(LAPTOP));
}

/// A stolen signer that is still trusted can say that it retires any number of nodes.
// spec: MTRU#taking-over
#[test]
fn many_retirements_of_no_signer_have_trust_worked_out_no_more_than_few_do() {
    let (host, signer) = (NodeType::HOST_SIGNER, NodeType::DEVICE_SIGNER);
    let retire = |by: NodeId, whom: Option<(NodeId, NodeType)>, count: u8| {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        let central = &mut servers[0];
        for phone in [PHONE, FRIEND] {
            mesh.sign(CENTRAL, admits(phone, signer));
        }
        mesh.tell(central);
        let held = mesh.0.len();
        for byte in 100..100 + count {
            let (node, node_type) = whom.unwrap_or((node(byte), signer));
            mesh.sign(by, removes(node, node_type, Some(Reason::Retired)));
        }
        WORKED_OUT.set(0);
        let signed = central.hear_in(vec![mesh.0.split_off(held)]);
        assert_eq!(signed, []);
        WORKED_OUT.get()
    };
    for (by, whom) in [
        (PHONE, None),
        (CLINIC, None),
        // Of these, it may remove none.
        (PHONE, Some((FACILITY, host))),
        (PHONE, Some((FRIEND, signer))),
        (PHONE, Some((CENTRAL, host))),
        (CLINIC, Some((CENTRAL, host))),
        // This is for an operator to confirm.
        (CLINIC, Some((FACILITY, host))),
    ] {
        assert_eq!(retire(by, whom, 20), retire(by, whom, 2), "{by} {whom:?}");
    }
}

/// What a signer that is to be taken over from did can be in those just before it.
// spec: MTRU#taking-over
#[test]
fn a_signer_is_taken_over_from_with_all_that_came_before_at_once() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let central = &mut servers[0];
    let signer = NodeType::DEVICE_SIGNER;
    let [by_phone, by_friend, by_late, late] = [LAPTOP, node(22), node(23), node(24)];
    for phone in [PHONE, FRIEND] {
        mesh.sign(CENTRAL, admits(phone, signer));
    }
    for (by, device) in [(PHONE, by_phone), (FRIEND, by_friend), (late, by_late)] {
        mesh.sign(by, admits(device, NodeType::DEVICE_MEMBER));
    }
    mesh.tell(central);
    let held = mesh.0.len();

    mesh.sign(FACILITY, removes(PHONE, signer, Some(Reason::Revoked)));
    mesh.sign(PHONE, Membership::departure(PHONE, signer));
    mesh.sign(FRIEND, removes(by_phone, NodeType::DEVICE_MEMBER, None));
    mesh.sign(CLINIC, removes(FRIEND, signer, Some(Reason::Retired)));
    let admits_late = Membership {
        admits: admits(late, signer).admits,
        ..removes(by_phone, NodeType::DEVICE_MEMBER, None)
    };
    mesh.sign(FACILITY, admits_late);
    mesh.sign(late, Membership::departure(late, signer));
    let signed = central.hear_at_once_or_not(mesh.0.split_off(held));
    let admitted = signed.iter().flat_map(|said| &said.admits);
    let admitted: Vec<_> = admitted.map(|said| said.node).collect();
    assert_eq!(admitted, [by_friend, by_late]);
    let removed = signed.iter().flat_map(|said| &said.removes);
    let removed: Vec<_> = removed.map(|said| said.node).collect();
    assert_eq!(removed, [by_phone]);
}

/// A statement that admits a node in a way that can't be read here.
fn admits_unread(node: NodeId, node_type: u64) -> Membership {
    Membership {
        unread: vec![UnreadAdmission {
            node,
            node_type: GivenType::from_number(node_type),
        }],
        ..Membership::default()
    }
}

/// A removal that says something not known here, which the number tells from
/// others.
fn removes_oddly(node: NodeId, node_type: NodeType, said: u8) -> Membership {
    Membership {
        removes: vec![Removal {
            unknown: UnknownFields::made(&[0x18, 50], &[said]),
            ..Removal::new(node, node_type)
        }],
        ..Membership::default()
    }
}

impl Server {
    fn unread(&self) -> Vec<NodeId> {
        self.view.unread().keys().copied().collect()
    }
}

// spec: MWIR#membership-statements
// spec: MTRU#unread-node
#[test]
fn a_node_is_unread_where_only_what_is_not_known_keeps_it_from_being_trusted() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let [later, its_own, by_phone, by_stranger, limited_host] = [21, 22, 23, 24, 25].map(node);
    mesh.sign(FACILITY, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(FACILITY, admits_unread(later, 9));
    // Whatever an unread node admits is unread as well, known or not.
    mesh.sign(later, admits(its_own, NodeType::DEVICE_MEMBER));
    mesh.sign(PHONE, admits_unread(by_phone, 9));
    mesh.sign(FRIEND, admits_unread(by_stranger, 9));
    // A phone may not admit a host, whatever else it says.
    mesh.sign(PHONE, admits_unread(limited_host, 1));
    let central = &mut servers[0];
    mesh.tell(central);
    assert_eq!(central.unread(), [later, its_own, by_phone]);
    assert_eq!(central.others(), [FACILITY, PHONE]);
    assert_eq!(central.view.standing(later), Standing::Unknown);
    assert_eq!(central.view.known_type(later), None);
    assert_eq!(central.view.unread()[&its_own].admitted_by, later);

    // One that can be read has it trusted after all.
    mesh.sign(CENTRAL, admits(by_phone, NodeType::DEVICE_MEMBER));
    mesh.tell(central);
    assert_eq!(central.unread(), [later, its_own]);
    assert!(central.others().contains(&by_phone));

    // A removal prevails, whatever type it gives.
    mesh.sign(FACILITY, removes(later, GivenType::Unknown(9), None));
    mesh.tell(central);
    assert_eq!(central.unread(), []);
    assert_eq!(central.view.standing(later), Standing::Removed);
}

// spec: MTRU#trusted-nodes
// spec: MWIR#membership-statements
#[test]
fn an_unread_node_is_never_taken_for_one_of_a_later_step() {
    for of_earlier_step in [
        NodeType::HOST_SIGNER,
        NodeType::HOST_MEMBER,
        NodeType::DEVICE_SIGNER,
    ] {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        let later = node(21);
        mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
        mesh.sign(PHONE, admits(later, NodeType::DEVICE_MEMBER));
        mesh.sign(PHONE, removes(later, NodeType::DEVICE_MEMBER, None));
        let central = &mut servers[0];
        mesh.tell(central);
        assert_eq!(central.view.standing(later), Standing::Removed);

        // Whoever says otherwise, and however it is said.
        mesh.sign(FACILITY, admits_unread(later, 4));
        mesh.sign(CLINIC, admits_unread(later, of_earlier_step.number()));
        mesh.tell(central);
        assert_eq!(central.unread(), [later]);
        assert_eq!(central.view.standing(later), Standing::Unknown);
        assert_eq!(central.view.known_type(later), Some(of_earlier_step));
    }

    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL]);
    let tablet = node(22);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(CENTRAL, admits_unread(tablet, 4));
    mesh.sign(PHONE, admits(tablet, NodeType::DEVICE_MEMBER));
    mesh.tell(&mut servers[0]);
    assert!(servers[0].trusts(tablet), "it is of the same step");
}

/// A later version can have it admitted in an old form as well as in a new one.
// spec: MWIR#membership-statements
// spec: MTRU#taking-over
#[test]
fn no_device_says_what_a_node_of_a_later_type_is() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let (later, its_own) = (node(21), node(22));
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(FACILITY, admits_unread(later, 9));
    mesh.sign(PHONE, admits(later, NodeType::DEVICE_MEMBER));
    mesh.sign(later, admits(its_own, NodeType::DEVICE_MEMBER));
    let central = &mut servers[0];
    mesh.tell(central);
    assert_eq!(central.unread(), [later, its_own]);
    assert_eq!(central.view.known_type(later), None);

    // A host signer may say so, and then the device still has no part in it.
    let in_old_form = mesh.sign(FACILITY, admits(later, NodeType::DEVICE_MEMBER));
    mesh.tell(central);
    assert!(central.trusts(later));
    let shown = central.statements.admissions_of(&central.view, later);
    assert!(shown.contains(&in_old_form));
    let by_phone = |id: &StatementId| central.statements.signed(*id).unwrap().0 == PHONE;
    assert!(!shown.iter().any(by_phone));
    let review = central.plan(PHONE, &revoked(&[], &[])).unwrap().review;
    assert_eq!(review.admitted, []);
    let said = central.plan(PHONE, &retired()).unwrap().said;
    assert!(said.iter().all(|said| said.admits.is_empty()));
}

/// Newer hosts refuse what a phone may not remove, and would go by it from a host.
// spec: MTRU#taking-over
#[test]
fn no_removal_of_a_node_of_a_later_type_is_taken_over() {
    let (later, its_own, tablet) = (node(21), node(22), node(23));
    let member = GivenType::from(NodeType::DEVICE_MEMBER);
    let retires = removes(PHONE, NodeType::DEVICE_SIGNER, Some(Reason::Retired));
    let leaves = Membership::departure(PHONE, NodeType::DEVICE_SIGNER);
    for called in [GivenType::Unknown(9), member, NodeType::HOST_SIGNER.into()] {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        for device in [LAPTOP, tablet] {
            mesh.sign(CENTRAL, admits(device, NodeType::DEVICE_MEMBER));
        }
        mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
        mesh.sign(FACILITY, admits_unread(later, 4));
        mesh.sign(CLINIC, admits_unread(later, 9));
        // The phone may be lying, and only an unread node says what this one is.
        mesh.sign(later, admits_unread(its_own, 9));
        for node in [later, its_own] {
            mesh.sign(PHONE, removes(node, called, None));
        }
        mesh.sign(PHONE, removes(LAPTOP, member, None));
        let central = &mut servers[0];
        mesh.tell(central);
        for node in [later, its_own] {
            assert_eq!(central.view.standing(node), Standing::Removed);
        }

        let removed_by_it = |mesh: &Mesh, from: usize| -> Vec<_> {
            let said = mesh.0[from..].iter().filter(|(_, by, _)| *by == CENTRAL);
            let removed = said.flat_map(|(_, _, said)| &said.removes);
            removed.map(|said| (said.node, said.node_type)).collect()
        };
        let before = mesh.0.len();
        for (signer, said) in [(FACILITY, &retires), (PHONE, &leaves)] {
            let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
            mesh.sign(signer, said.clone());
            mesh.tell(&mut central);
            assert_eq!(removed_by_it(&mesh, before), [(LAPTOP, member)]);
            assert_eq!(central.unread(), [later, its_own]);
        }
        let phone = (PHONE, NodeType::DEVICE_SIGNER.into());
        {
            let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
            mesh.remove(&mut central, PHONE, &retired()).unwrap();
            assert_eq!(removed_by_it(&mesh, before), [(LAPTOP, member), phone]);
        }
        // Whoever revokes it is shown them, and has the last word.
        for undo in [&[][..], &[later, its_own]] {
            let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
            let choices = revoked(&[], undo);
            let (_, review) = mesh.remove(&mut central, PHONE, &choices).unwrap();
            let shown = review.removed.iter().map(|dropped| dropped.node);
            assert_eq!(shown.collect::<Vec<_>>(), [LAPTOP, later, its_own]);
            let mut expected = vec![(LAPTOP, member), phone];
            if undo.is_empty() {
                let of_later_type = [later, its_own].map(|node| (node, GivenType::Unknown(9)));
                expected.splice(1..1, of_later_type);
            }
            assert_eq!(removed_by_it(&mesh, before), expected);
        }

        // A host signer may remove a node of any type, and that is the same.
        mesh.sign(FACILITY, admits_unread(later, 9));
        mesh.sign(CLINIC, removes(later, called, None));
        mesh.sign(CLINIC, removes(tablet, member, None));
        mesh.tell(central);
        for is_retired in [false, true] {
            let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
            let before = mesh.0.len();
            let mut expected = vec![(tablet, member)];
            if is_retired {
                mesh.remove(&mut central, CLINIC, &retired()).unwrap();
                expected.push((CLINIC, NodeType::HOST_SIGNER.into()));
            } else {
                mesh.sign(CLINIC, Membership::departure(CLINIC, NodeType::HOST_SIGNER));
                mesh.tell(&mut central);
            }
            assert_eq!(removed_by_it(&mesh, before), expected);
        }
    }
}

impl Mesh {
    /// Have a signer leave, or a server's own operator retire it, and give what the
    /// server signs to remove others.
    fn take_over(&mut self, server: &mut Server, from: NodeId, is_retired: bool) -> Vec<NodeId> {
        let before = self.0.len();
        if is_retired {
            self.remove(server, from, &retired()).unwrap();
        } else {
            let node_type = server.view.known_type(from).unwrap();
            self.sign(from, Membership::departure(from, node_type));
            self.tell(server);
        }
        let said = self.0[before..]
            .iter()
            .filter(|(_, by, _)| *by == server.me);
        let removed = said.flat_map(|(_, _, said)| &said.removes);
        let removed = removed.map(|said| said.node);
        removed.filter(|node| *node != from).collect()
    }

    /// What a node makes of the same statements once it is of a version that knows
    /// of every type, where each that wasn't known is a host signer.
    fn once_upgraded(&self, me: NodeId) -> View {
        let known = |given: GivenType| given.known().unwrap_or(NodeType::HOST_SIGNER);
        let mut upgraded = Statements::default();
        for (id, signer, mut said) in self.0.clone() {
            for unread in std::mem::take(&mut said.unread) {
                let admission = Admission::new(unread.node, known(unread.node_type));
                said.admits.push(admission);
            }
            for removal in &mut said.removes {
                removal.node_type = known(removal.node_type).into();
            }
            upgraded.insert(id, signer, said);
        }
        upgraded.seen_by(me)
    }
}

/// Whoever has the key of a signer can have it say of any node that it is a device.
// spec: MTRU#taking-over
#[test]
fn a_host_that_is_upgraded_has_cut_off_no_host_whose_removal_it_could_not_judge() {
    let (later, led_to) = (node(21), node(22));
    let (member, signer) = (NodeType::DEVICE_MEMBER, NodeType::DEVICE_SIGNER);
    let removes_later = || removes(later, GivenType::Unknown(9), None);
    // The admission has a field that isn't known here.
    let admits_oddly = || admits_unread(later, signer.number());
    let leads_to = |admits| vec![(later, admits)];
    let as_host = || leads_to(admits(led_to, NodeType::HOST_SIGNER));
    let led_to_as_member = |by| {
        let removal = removes(led_to, member, None);
        vec![(by, admits(led_to, member)), (by, removal)]
    };
    let later_as_member = vec![
        (CLINIC, admits(later, member)),
        (CLINIC, removes(later, member, None)),
    ];
    let later_as_signer = vec![
        (CLINIC, admits_oddly()),
        (CLINIC, removes(later, signer, Some(Reason::Revoked))),
    ];
    let by_phone_with_later = [
        (PHONE, admits(later, member)),
        (PHONE, removes(later, member, None)),
    ];
    let cases = [
        (CLINIC, later, vec![(CLINIC, removes_later())]),
        (CLINIC, later, later_as_member),
        (CLINIC, later, later_as_signer),
        (PHONE, led_to, [as_host(), led_to_as_member(PHONE)].concat()),
        (
            PHONE,
            led_to,
            [leads_to(admits_unread(led_to, 9)), led_to_as_member(PHONE)].concat(),
        ),
        (
            PHONE,
            led_to,
            [
                as_host(),
                by_phone_with_later.to_vec(),
                led_to_as_member(PHONE),
            ]
            .concat(),
        ),
        (
            PHONE,
            led_to,
            [
                as_host(),
                vec![(later, Membership::departure(later, NodeType::HOST_SIGNER))],
                led_to_as_member(PHONE),
            ]
            .concat(),
        ),
        // Nor is it for good that it goes by the removal of what led to it.
        (
            CLINIC,
            led_to,
            [
                as_host(),
                vec![(CLINIC, removes_later())],
                led_to_as_member(CLINIC),
            ]
            .concat(),
        ),
        (
            PHONE,
            led_to,
            [
                as_host(),
                vec![(CLINIC, removes_later())],
                led_to_as_member(PHONE),
            ]
            .concat(),
        ),
    ];
    for (number, (from, host, said)) in cases.into_iter().enumerate() {
        for is_retired in [false, true] {
            let case = format!("case {number}, retired: {is_retired}");
            let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
            mesh.sign(CENTRAL, admits(PHONE, signer));
            mesh.sign(FACILITY, admits_unread(later, 9));
            for (signer, said) in said.clone() {
                mesh.sign(signer, said);
            }
            let central = &mut servers[0];
            mesh.tell(central);
            assert_eq!(central.view.standing(host), Standing::Removed, "{case}");
            assert_eq!(mesh.take_over(central, from, is_retired), [], "{case}");
            if from != CLINIC {
                mesh.take_over(central, CLINIC, is_retired);
            }
            let standing = mesh.once_upgraded(CENTRAL).standing(host);
            // What one that has left had let in waits for another to have done so.
            if central.view.standing(later) != Standing::Departed {
                let trusted = Standing::Trusted(NodeType::HOST_SIGNER);
                assert_eq!(standing, trusted, "{case}");
            }
        }
    }
}

/// Its admission can be yet to come.
// spec: MTRU#taking-over
#[test]
fn a_removal_that_gives_a_type_not_known_here_is_not_taken_over() {
    for is_retired in [false, true] {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        mesh.sign(CLINIC, removes(node(21), GivenType::Unknown(9), None));
        let central = &mut servers[0];
        mesh.tell(central);
        assert_eq!(mesh.take_over(central, CLINIC, is_retired), []);
    }
}

/// Whoever has a lost tablet would otherwise have it trusted again.
// spec: MTRU#taking-over
#[test]
fn nobody_keeps_a_removal_from_being_taken_over_whose_word_counts_for_nothing() {
    let (later, member, tablet) = (node(21), node(22), node(23));
    let as_host = || admits(tablet, NodeType::HOST_SIGNER);
    let by_phone = vec![
        (PHONE, admits_unread(tablet, 9)),
        (PHONE, as_host()),
        (PHONE, admits(FRIEND, NodeType::HOST_SIGNER)),
        (FRIEND, as_host()),
        (PHONE, admits_unread(FRIEND, 9)),
    ];
    let by_member = vec![
        (FACILITY, admits(member, NodeType::HOST_MEMBER)),
        (member, as_host()),
    ];
    let by_removed = vec![(FACILITY, admits_unread(later, 9)), (later, as_host())];
    for (said, own_operator_removes) in [
        (by_phone, None),
        (by_member, None),
        (by_removed, Some(later)),
    ] {
        for is_retired in [false, true] {
            let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
            mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
            mesh.sign(FACILITY, admits(tablet, NodeType::DEVICE_MEMBER));
            for (signer, said) in said.clone() {
                mesh.sign(signer, said);
            }
            mesh.sign(PHONE, removes(tablet, NodeType::DEVICE_MEMBER, None));
            let central = &mut servers[0];
            mesh.tell(central);
            if let Some(node) = own_operator_removes {
                mesh.remove(central, node, &revoked(&[], &[])).unwrap();
            }
            assert_eq!(mesh.take_over(central, PHONE, is_retired), [tablet]);
            assert_eq!(central.view.standing(tablet), Standing::Removed);
        }
    }
}

// spec: MTRU#retired-and-revoked-signers
// spec: MTRU#removing-a-node
// spec: MSHM#reviewing-a-removal
#[test]
fn an_unread_node_can_be_removed_and_shows_where_its_signer_is() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let (later, its_own, tablet) = (node(21), node(22), node(23));
    mesh.sign(CENTRAL, admits(tablet, NodeType::DEVICE_MEMBER));
    mesh.sign(FACILITY, admits_unread(later, 9));
    mesh.sign(later, admits(its_own, NodeType::DEVICE_MEMBER));
    mesh.sign(later, removes(tablet, NodeType::DEVICE_MEMBER, None));
    let central = &mut servers[0];
    mesh.tell(central);

    let retired = Choices {
        reason: Some(Reason::Retired),
        ..Choices::default()
    };
    for choices in [&retired, &revoked(&[], &[])] {
        let plan = central.plan(FACILITY, choices).unwrap();
        assert_eq!(plan.review.unread, [later, its_own]);
        let removed = plan.said.iter().flat_map(|said| &said.removes);
        let removed: Vec<_> = removed.map(|removal| removal.node).collect();
        assert_eq!(removed, [FACILITY]);
    }

    let review = central.plan(later, &revoked(&[], &[])).unwrap().review;
    assert_eq!(review.unread, [its_own]);
    // Nothing says whether it is a signer, so a reason can be left out.
    let (id, review) = mesh.remove(central, later, &Choices::default()).unwrap();
    assert_eq!(review.unread, [its_own]);
    let said = &central.statements.get(id).unwrap().removes;
    assert_eq!(said, &[Removal::new(later, GivenType::Unknown(9))]);
    assert_eq!(central.unread(), []);
    assert_eq!(central.others(), [FACILITY, tablet]);
    assert_eq!(
        central.plan(later, &Choices::default()).unwrap_err(),
        ReviewError::Gone { node: later }
    );
}

/// Whoever has its key could have it name any node there is.
// spec: MTRU#retired-and-revoked-signers
// spec: MTRU#taking-over
// spec: MSHM#reviewing-a-removal
#[test]
fn an_unread_node_is_removed_alone_whomever_it_names() {
    let host = NodeType::HOST_SIGNER.number();
    for (given, needs_reason) in [(9, false), (host, true)] {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        let (later, tablet, branch) = (node(21), node(22), node(23));
        mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
        mesh.sign(CENTRAL, admits(branch, NodeType::HOST_MEMBER));
        mesh.sign(PHONE, admits(LAPTOP, NodeType::DEVICE_MEMBER));
        mesh.sign(CLINIC, admits(tablet, NodeType::DEVICE_MEMBER));
        mesh.sign(FACILITY, admits_unread(later, given));
        for host in [FACILITY, CLINIC, branch] {
            mesh.sign(later, admits(host, NodeType::HOST_SIGNER));
        }
        mesh.sign(later, admits(PHONE, NodeType::DEVICE_SIGNER));
        mesh.sign(later, removes(LAPTOP, NodeType::DEVICE_MEMBER, None));
        mesh.sign(later, removes(tablet, NodeType::DEVICE_MEMBER, None));
        let central = &mut servers[0];
        mesh.tell(central);
        let everyone = central.others();
        assert_eq!(everyone, [FACILITY, CLINIC, PHONE, LAPTOP, tablet, branch]);

        let refused = |choices| central.plan(later, &choices).unwrap_err();
        for choices in [revoked(&[FACILITY], &[]), revoked(&[], &[FACILITY])] {
            let none = ReviewError::NoSuchChoice { node: FACILITY };
            assert_eq!(refused(choices), none);
        }
        let none = ReviewError::NoSuchChoice { node: tablet };
        assert_eq!(refused(revoked(&[], &[tablet])), none);

        let no_reason = (!needs_reason).then(Choices::default);
        let with_reason = [retired(), revoked(&[], &[])];
        for choices in no_reason.into_iter().chain(with_reason) {
            let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
            let before = mesh.0.len();
            let (_, review) = mesh.remove(&mut central, later, &choices).unwrap();
            assert_eq!((review.admitted, review.removed), (vec![], vec![]));
            let said = &mesh.0[before..];
            assert!(said.iter().all(|(_, _, said)| said.admits.is_empty()));
            let removed = said.iter().flat_map(|(_, _, said)| &said.removes);
            let removed: Vec<_> = removed.map(|removal| removal.node).collect();
            assert_eq!(removed, [later]);
            assert_eq!(central.others(), everyone);
            let branch = central.view.standing(branch);
            assert_eq!(branch, Standing::Trusted(NodeType::HOST_MEMBER));
        }
    }
}

// spec: MTRU#retired-and-revoked-signers
// spec: MSHM#reviewing-a-removal
#[test]
fn a_node_that_a_removal_has_trusted_is_not_shown_to_drop_out() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let tablet = node(21);
    mesh.sign(CENTRAL, admits(PHONE, NodeType::DEVICE_SIGNER));
    mesh.sign(PHONE, admits(tablet, NodeType::DEVICE_MEMBER));
    mesh.sign(
        FACILITY,
        admits_unread(tablet, NodeType::DEVICE_SIGNER.number()),
    );
    let central = &mut servers[0];
    mesh.tell(central);
    assert_eq!(central.unread(), [tablet]);
    for choices in [retired(), revoked(&[], &[])] {
        let (mut mesh, mut central) = (Mesh(mesh.0.clone()), central.clone());
        let (_, review) = mesh.remove(&mut central, FACILITY, &choices).unwrap();
        assert!(central.trusts(tablet));
        assert_eq!(review.unread, []);
    }
}

// spec: MSHM#reviewing-a-removal
#[test]
fn nobody_is_shown_to_go_with_a_member_whatever_it_has_signed() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let (tablet, made_up) = (node(21), node(22));
    mesh.sign(FACILITY, admits_unread(tablet, 4));
    mesh.sign(tablet, admits(made_up, NodeType::DEVICE_MEMBER));
    let central = &mut servers[0];
    mesh.tell(central);
    assert_eq!(central.unread(), [tablet, made_up]);
    let review = central.plan(tablet, &Choices::default()).unwrap().review;
    assert_eq!(review.unread, []);
}

// spec: MWIR#membership-statements
// spec: MTRU#taking-over
#[test]
fn what_is_taken_over_says_everything_that_the_removals_did() {
    for (copies, signed) in [(1, 1), (3, 3), (16, 16), (17, 1)] {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
        mesh.sign(FACILITY, admits(FRIEND, NodeType::DEVICE_SIGNER));
        mesh.sign(FACILITY, admits(LAPTOP, NodeType::DEVICE_MEMBER));
        for said in 0..copies {
            mesh.sign(FRIEND, removes_oddly(LAPTOP, NodeType::DEVICE_MEMBER, said));
        }
        let central = &mut servers[0];
        mesh.tell(central);
        mesh.sign(
            FACILITY,
            removes(FRIEND, NodeType::DEVICE_SIGNER, Some(Reason::Retired)),
        );
        mesh.tell(central);
        let own: Vec<_> = central.statements.removals_by(CENTRAL).collect();
        assert_eq!(own.len(), signed, "of {copies}");
        let statements: BTreeSet<_> = own.iter().map(|own| own.statement).collect();
        assert_eq!(statements.len(), signed, "each in one of its own");
        let plain = own[0].removal.unknown == UnknownFields::default();
        assert_eq!(plain, copies > 16);

        // Once it has said all of it there is no more to say.
        let before = mesh.0.len();
        for said in 0..copies {
            mesh.sign(FRIEND, removes_oddly(LAPTOP, NodeType::DEVICE_MEMBER, said));
        }
        mesh.tell(central);
        assert_eq!(mesh.0.len(), before + usize::from(copies));
    }
}

// spec: MWIR#membership-statements
// spec: MTRU#removing-a-host-node
#[test]
fn confirming_a_removal_says_everything_that_it_did() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    for said in 0..2 {
        mesh.sign(FACILITY, removes_oddly(CLINIC, NodeType::HOST_SIGNER, said));
    }
    let central = &mut servers[0];
    mesh.tell(central);
    assert!(central.others().contains(&CLINIC));
    mesh.remove(central, CLINIC, &revoked(&[], &[])).unwrap();
    let own = central.statements.removals_by(CENTRAL);
    let own = own.filter(|own| own.removal.node == CLINIC);
    let said: BTreeSet<_> = own.map(|own| own.removal.unknown).collect();
    let expected = [0, 1].map(|said| UnknownFields::made(&[0x18, 50], &[said]));
    assert_eq!(said, BTreeSet::from(expected));
}

// spec: MWIR#membership-statements
// spec: MTRU#revoking-a-signer
#[test]
fn what_goes_with_a_revoked_signer_is_removed_with_everything_that_another_said() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
    let let_in = node(21);
    mesh.sign(CLINIC, admits(let_in, NodeType::HOST_SIGNER));
    mesh.sign(FACILITY, removes_oddly(let_in, NodeType::HOST_SIGNER, 7));
    let revocation = removes(CLINIC, NodeType::HOST_SIGNER, Some(Reason::Revoked));
    mesh.sign(FACILITY, revocation);
    let central = &mut servers[0];
    mesh.tell(central);
    assert!(central.trusts(let_in) && central.trusts(CLINIC));
    let choices = revoked(&[FACILITY], &[]);
    mesh.remove(central, CLINIC, &choices).unwrap();
    let own = central.statements.removals_by(CENTRAL);
    let own = own.filter(|own| own.removal.node == let_in);
    let own: Vec<_> = own.map(|own| own.removal).collect();
    let expected = Removal {
        reason: Some(Reason::Revoked),
        unknown: UnknownFields::made(&[0x18, 50], &[7]),
        ..Removal::new(let_in, NodeType::HOST_SIGNER)
    };
    assert_eq!(own, [expected]);
}

// spec: MWIR#membership-statements
// spec: MTRU#retired-and-revoked-signers
#[test]
fn an_unread_node_is_a_signer_if_any_host_that_admits_it_says_so() {
    let (member, signer) = (NodeType::HOST_MEMBER, NodeType::HOST_SIGNER);
    let (phone, tablet) = (NodeType::DEVICE_SIGNER, NodeType::DEVICE_MEMBER);
    let later = node(21);
    let among = |by: [NodeId; 2], types: [u64; 2]| {
        let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY, CLINIC]);
        for device in [PHONE, FRIEND] {
            mesh.sign(CENTRAL, admits(device, phone));
        }
        for (by, node_type) in by.into_iter().zip(types) {
            mesh.sign(by, admits_unread(later, node_type));
        }
        mesh.tell(&mut servers[0]);
        (mesh, servers.remove(0))
    };
    for turned in [false, true] {
        let turn = |mut types: [u64; 2]| {
            if turned {
                types.reverse();
            }
            types
        };
        let (mut mesh, mut central) = among(
            [FACILITY, CLINIC],
            turn([member, signer].map(NodeType::number)),
        );
        assert_eq!(central.view.known_type(later), Some(signer));
        let refused = central.plan(later, &Choices::default()).unwrap_err();
        assert_eq!(refused, ReviewError::NoReason { node: later });
        mesh.remove(&mut central, later, &retired()).unwrap();
        assert_eq!(central.unread(), []);

        // One that says more than is known here goes ahead of any other.
        let (_, central) = among([FACILITY, CLINIC], turn([tablet.number(), 9]));
        assert_eq!(central.view.known_type(later), None);
        // Of two steps, it is the earlier.
        let (_, central) = among(
            [FACILITY, CLINIC],
            turn([member, phone].map(NodeType::number)),
        );
        assert_eq!(central.view.known_type(later), Some(member));
        // What a device says is only for where no host says anything.
        let (_, central) = among([FACILITY, PHONE], [9, tablet.number()]);
        assert_eq!(central.view.known_type(later), None);
        let (_, central) = among([FRIEND, PHONE], turn([9, tablet.number()]));
        assert_eq!(central.view.known_type(later), None);
    }
}

// spec: MWIR#membership-statements
// spec: MTRU#departure
#[test]
fn an_unread_node_that_has_left_is_still_one_that_is_known_of() {
    let (mut mesh, mut servers) = Mesh::of(&[CENTRAL, FACILITY]);
    let later = node(21);
    mesh.sign(FACILITY, admits_unread(later, 9));
    mesh.sign(later, Membership::departure(later, NodeType::DEVICE_SIGNER));
    mesh.sign(
        FRIEND,
        Membership::departure(FRIEND, NodeType::DEVICE_SIGNER),
    );
    let central = &mut servers[0];
    mesh.tell(central);
    let refused = |node| central.plan(node, &Choices::default()).unwrap_err();
    assert_eq!(refused(later), ReviewError::Gone { node: later });
    assert!(central.view.knows(later));
    assert!(central.view.known().any(|node| node == later));
    // Nobody ever said that this one belonged.
    assert_eq!(refused(FRIEND), ReviewError::UnknownNode { node: FRIEND });
    assert!(!central.view.knows(FRIEND));
}
