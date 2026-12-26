//! How the trust lists and what goes with them spread.

use super::*;
use crate::{
    state::Happening,
    trust::{Decision, EntryState},
};

impl Running {
    fn standing(&self, seed: u8) -> Standing {
        self.node.standing(id(seed))
    }

    fn state_of(&self, entry: StatementId) -> Option<EntryState> {
        let changing = self.node.inner.changing.lock().unwrap();
        changing.book.assessment().state(entry)
    }

    /// The nodes that `by` has approved, as far as this node knows.
    fn approved_by(&self, by: u8) -> Vec<NodeId> {
        let changing = self.node.inner.changing.lock().unwrap();
        let approvals = changing.book.list().approvals_by(id(by));
        let mut approved: Vec<_> = approvals.map(|(_, said)| said.node).collect();
        approved.sort();
        approved
    }

    fn happened(&self) -> Vec<Happening> {
        let happened = self.state.snapshot().happened;
        happened.into_iter().map(|(what, _)| what).collect()
    }

    /// Have the state hold what this does, for a node that is to know it.
    fn knowing(setup: Setup, changes: impl IntoIterator<Item = Change>) -> Setup {
        let mut saved = setup.state.snapshot();
        for change in changes {
            saved.apply(&change);
        }
        Setup {
            state: Arc::new(MemoryState::new(saved)),
            ..setup
        }
    }
}

fn sorted(seeds: &[u8]) -> Vec<NodeId> {
    let mut nodes: Vec<_> = seeds.iter().copied().map(id).collect();
    nodes.sort();
    nodes
}

const FOUNDER: (u8, NodeType) = (1, HOST_SIGNER);

// spec: MWIR#untrusted-nodes
// spec: MTRU#trust-roots
#[tokio::test(start_paused = true)]
async fn a_host_reaches_one_that_has_never_heard_of_it() {
    // 1 admitted 2 and 3, and only told each of itself. It is switched off.
    for (from, to) in [(2, 3), (3, 2)] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
        let two = mesh.start(mesh.setup_with(2, &[FOUNDER, (2, HOST_SIGNER)]));
        let three = mesh.start(mesh.setup_with(3, &[FOUNDER, (3, DEVICE_MEMBER)]));
        let (from, to) = match from < to {
            true => (&two, &three),
            false => (&three, &two),
        };
        let connection = from.reach(to).await.unwrap();
        assert_eq!(connection.peer(), to.id());
        assert_eq!(two.standing(3), Standing::Trusted(DEVICE_MEMBER));
        assert_eq!(three.standing(2), Standing::Trusted(HOST_SIGNER));
        // spec: MIDN#counters
        assert!(two.state.snapshot().seen.contains_key(&id(3)));

        // spec: MTRU#approvals
        settle().await;
        assert_eq!(three.approved_by(2), sorted(&[3]));
        let approval = two.state.snapshot().statements.into_values();
        let mut admitted_by = approval.filter_map(|(_, signed)| {
            match (signed.statement.signer(), signed.statement.unlimited()) {
                (signer, Content::Approval(said)) if signer == id(2) => Some(said.admitted_by),
                _ => None,
            }
        });
        assert_eq!(
            admitted_by.next(),
            Some(id(1)),
            "not the one that signed it"
        );
    }
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn an_acceptor_shows_a_stranger_none_of_its_approvals() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let one = mesh.node(1);
    let stranger = mesh.stranger(9);
    let before = stranger.approved_by(1);
    assert!(stranger.reach(&one).await.is_err());
    settle().await;
    assert_eq!(stranger.approved_by(1), before);
    assert_eq!(stranger.standing(2), Standing::Unknown);
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn nothing_but_approvals_is_taken_from_a_node_not_yet_trusted() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    let stranger = mesh.stranger(9);
    let calling = tokio::spawn({
        let (node, at) = (stranger.node.clone(), one.at());
        async move { node.connect(Some(id(1)), &at).await }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let connection = {
        let changing = stranger.node.inner.changing.lock().unwrap();
        changing.connections.values().next().unwrap().clone()
    };
    let founder = identity(1);
    let departure = Statement::sign(
        &identity(2),
        MESH,
        Content::Departure(crate::statement::Departure { approvals: vec![] }),
    );
    let vouching = approval(9, 7, HOST_SIGNER, MESH);
    let Change::Statement(vouching) = vouching else {
        unreachable!()
    };
    let key = |seed| identity(seed).public().clone();
    let _stream = send_stream(
        &connection,
        &[
            vec![2],
            encode_passed(Some(&key(2)), &departure),
            encode_passed(Some(founder.public()), &signed_secret(1, 1)),
            encode_passed(Some(&key(9)), &vouching.statement),
        ],
    )
    .await;
    settle().await;
    assert_eq!(one.standing(2), Standing::Trusted(HOST_SIGNER));
    assert_eq!(one.holds(), 1);
    let held = one.state.snapshot().statements;
    assert!(held.contains_key(&vouching.id()));
    assert_eq!(one.standing(7), Standing::Unknown);
    assert!(calling.await.unwrap().is_err());
}

// spec: MWIR#untrusted-nodes
// spec: MTRU#distrust-entries
#[tokio::test(start_paused = true)]
async fn a_distrusted_node_is_handed_the_entry_against_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let entry = one.distrust(2);
    for from_one in [false, true] {
        let refused = match from_one {
            true => one.reach(&two).await.map(drop),
            false => two.reach(&one).await.map(drop),
        };
        settle().await;
        assert!(from_one <= refused.is_err());
        assert!(two.node.connections().is_empty());
        assert_eq!(two.state_of(entry), Some(EntryState::AgainstSelf));
    }
}

// spec: MWIR#held-statements
// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn nodes_that_hold_the_same_send_each_other_only_summaries() {
    const MEMBERS: usize = 1500;

    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let key = identity(1);
    let members: Vec<_> = (0..MEMBERS)
        .map(|nth| {
            let mut node = [0xee; 32];
            node[..8].copy_from_slice(&nth.to_be_bytes());
            let content = Content::Approval(Approval {
                node: NodeId::from_bytes(node),
                node_type: DEVICE_MEMBER,
                admitted_by: id(1),
            });
            Change::Statement(Signed::by(&key, MESH, content))
        })
        .collect();
    let one = mesh.start(Running::knowing(mesh.setup(1), members));
    let (two, three) = (mesh.node(2), mesh.node(3));
    // A member is not sent the approvals of other members, and a signer is.
    one.reach(&two).await.unwrap();
    one.reach(&three).await.unwrap();
    settle().await;
    assert_eq!(two.approved_by(1).len(), MEMBERS + 3);
    assert_eq!(three.approved_by(1).len(), 3);
    for connection in one.node.connections() {
        connection.close();
    }
    settle().await;

    for other in [&two, &three] {
        mesh.network.forget();
        let connection = one.reach(other).await.unwrap();
        settle().await;
        let sent: usize = mesh
            .network
            .recorded()
            .iter()
            .map(|datagram| datagram.bytes.len())
            .sum();
        assert!(sent < 60_000, "{sent} bytes to agree on everything");
        let compared = connection.compared().borrow().clone();
        assert_eq!(*compared.listed.unwrap(), held::Buckets::default());
        connection.close();
        settle().await;
    }

    // One more is all that is sent.
    let Change::Statement(more) = approval(1, 9, DEVICE_MEMBER, MESH) else {
        unreachable!()
    };
    let changes = vec![Change::Statement(more)];
    let judged = {
        let book = &mut one.node.inner.changing.lock().unwrap().book;
        book.judge(changes, None, &Asker::NOBODY)
    };
    judged.unwrap();
    mesh.network.forget();
    one.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(two.standing(9), Standing::Trusted(DEVICE_MEMBER));
    let sent: usize = mesh
        .network
        .recorded()
        .iter()
        .map(|datagram| datagram.bytes.len())
        .sum();
    assert!(sent < 70_000, "{sent} bytes for one statement");
}

// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn a_node_that_never_says_what_it_holds_is_sent_everything() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let _one = mesh.node(1);
    let two = mesh.start(mesh.setup_with(2, &[FOUNDER, (2, HOST_SIGNER)]));
    let inner = &two.node.inner;
    let terms = inner.terms(two.id(), MESH, first_secret().id(), None, None);
    let tls = terms.handshake.client();
    let connection = inner
        .transport
        .connect(address(1), first_secret(), None, tls)
        .unwrap()
        .await
        .unwrap();
    let _streams = [
        connection.accept_uni().await.unwrap(),
        connection.accept_uni().await.unwrap(),
    ];
    tokio::time::sleep(Duration::from_secs(20)).await;
    let received = connection.stats().udp_rx.bytes;
    tokio::time::sleep(Duration::from_secs(15)).await;
    // Three approvals at least, of over 3 KB each.
    assert!(connection.stats().udp_rx.bytes > received + 9_000);
}

// spec: MTRU#distrust-entries
// spec: MWIR#confirmations
#[tokio::test(start_paused = true)]
async fn an_entry_against_a_host_waits_for_each_operator_and_is_confirmed() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let nodes = [mesh.node(1), mesh.node(2), mesh.node(3), mesh.node(4)];
    let [one, two, three, four] = &nodes;
    two.reach(one).await.unwrap();
    three.reach(two).await.unwrap();
    four.reach(two).await.unwrap();
    settle().await;

    let entry = one.distrust(3);
    settle().await;
    for (node, state) in [
        (one, EntryState::Applied),
        (two, EntryState::Pending),
        (three, EntryState::AgainstSelf),
        // It has the word of 1, which admitted it.
        (four, EntryState::Applied),
    ] {
        assert_eq!(node.state_of(entry), Some(state));
    }
    assert_eq!(three.node.connections().len(), 1, "2 still trusts it");
    let pending = |what: &Happening| matches!(what, Happening::EntryPending { .. });
    assert_eq!(
        two.happened().iter().filter(|what| pending(what)).count(),
        1
    );
    assert!(!four.happened().iter().any(pending));

    two.node.dismiss(entry, &Asker::NOBODY).unwrap();
    assert_eq!(two.state_of(entry), Some(EntryState::Dismissed));
    assert!(two.node.dismiss(entry, &Asker::NOBODY).is_err());
    let asked_by = Asker(Some("an operator".into()));
    let (subject, choices) = (Subject::Entry(entry), Choices::default());
    let confirm = |expected| two.node.remove(subject, &choices, &asked_by, |_| expected);
    assert!(matches!(confirm(false), Err(ChangeError::Outdated)));
    assert_eq!(two.state_of(entry), Some(EntryState::Dismissed));
    assert_eq!(confirm(true).unwrap(), entry);
    settle().await;
    assert_eq!(two.standing(3), Standing::Distrusted);
    assert!(three.node.connections().is_empty());
    let distrusted =
        two.state.snapshot().happened.into_iter().find(
            |(what, _)| matches!(what, Happening::NodeDistrusted { node, .. } if *node == id(3)),
        );
    assert_eq!(distrusted.unwrap().1, asked_by);
    for node in [one, two, four] {
        let changing = node.node.inner.changing.lock().unwrap();
        let mut confirmed: Vec<_> = changing.book.list().confirmed_by(entry).collect();
        confirmed.sort();
        assert_eq!(confirmed, sorted(&[1, 2]));
    }
}

// spec: MTRU#departure
// spec: MSHM#leaving
#[tokio::test(start_paused = true)]
async fn a_node_that_leaves_says_so_and_begins_again() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER, HOST_MEMBER]);
    let nodes = [mesh.node(1), mesh.node(2), mesh.node(3)];
    let [one, two, three] = &nodes;
    two.reach(one).await.unwrap();
    one.reach(three).await.unwrap();
    settle().await;

    let left = two.node.leave(&identity(20), true, &Asker::NOBODY).await;
    assert_eq!(left.unwrap().told, Some(vec![id(1)]));
    settle().await;
    for node in [one, three] {
        assert_eq!(node.standing(2), Standing::Departed);
        // spec: MTRU#departure
        assert_eq!(node.approved_by(2), sorted(&[1]));
    }
    assert_eq!(one.node.connections().len(), 1);

    let saved = two.state.snapshot();
    assert_eq!(saved.identities, [id(20)]);
    assert_ne!(saved.mesh, Some(MESH));
    assert!(saved.announcements.is_empty() && saved.statements.len() == 1);
    assert!(matches!(
        saved.happened[..],
        [(Happening::Left { previous: Some(MESH), node, .. }, _)] if node == id(20)
    ));
    let mut setup = mesh.setup(20);
    setup.state = two.state.clone();
    let again = mesh.start(setup);
    assert_eq!(again.standing(20), Standing::Trusted(HOST_SIGNER));

    // With nobody to hear it, it leaves all the same.
    let alone = mesh.node(4);
    let left = alone.node.leave(&identity(21), true, &Asker::NOBODY).await;
    assert_eq!(left.unwrap().told, Some(vec![]));
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn an_identity_is_made_primary_or_given_up_with_no_connection_dropped() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let several = {
        let mut setup = mesh.setup(2);
        setup.seeds = vec![2, 3];
        setup.state = Arc::new(MemoryState::new(admitted(&[2, 3], MESH, &mesh.nodes)));
        mesh.start(setup)
    };
    let one = mesh.node(1);
    several.reach(&one).await.unwrap();
    one.node.connect(Some(id(3)), &several.at()).await.unwrap();
    settle().await;
    assert_eq!(one.node.connections().len(), 2);

    several.node.make_primary(id(3), &Asker::NOBODY).unwrap();
    assert_eq!(several.node.identities(), [id(3), id(2)]);
    settle().await;
    assert_eq!(one.node.connections().len(), 2);
    let connection = several.reach_as_primary(&one).await;
    assert_eq!(connection.local(), id(3));

    assert!(
        several
            .node
            .give_up(id(3), true, &Asker::NOBODY)
            .await
            .is_err()
    );
    let left = several
        .node
        .give_up(id(2), true, &Asker::NOBODY)
        .await
        .unwrap();
    assert_eq!(left.told, Some(vec![id(1)]));
    settle().await;
    assert_eq!(one.standing(2), Standing::Departed);
    assert_eq!(one.standing(3), Standing::Trusted(HOST_SIGNER));
    assert!(
        one.node
            .connections()
            .iter()
            .all(|open| open.peer() == id(3))
    );
    assert_eq!(several.state.snapshot().identities, [id(3)]);
}

impl Running {
    async fn reach_as_primary(&self, other: &Self) -> Connection {
        self.node
            .connect(Some(other.id()), &other.at())
            .await
            .unwrap()
    }
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_node_that_stops_asks_its_peers_to_connect_again() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = two.reach(&one).await.unwrap();
    one.node.close().await;
    assert_eq!(connection.closed().await, End::Again);
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn a_connection_closed_for_no_known_reason_is_lost() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let mut one = one;
    for code in [0u32, 4, 1000] {
        let connection = two.reach(&one).await.unwrap();
        one.connected().await.quic().close(code.into(), b"");
        assert_eq!(connection.closed().await, End::Lost);
    }
}

// spec: MCON#rotation
// spec: MWIR#secret-endings
#[tokio::test(start_paused = true)]
async fn former_secrets_are_ended_whoever_still_needs_one() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_MEMBER, HOST_MEMBER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&one).await.unwrap();
    let new = one.node.rotate_secret(&Asker::NOBODY).unwrap();
    settle().await;
    assert_eq!([one.holds(), two.holds()], [2, 2], "4 is not heard from");
    assert!(three.node.end_former_secrets(&Asker::NOBODY).is_err());
    assert_eq!(one.node.end_former_secrets(&Asker::NOBODY).unwrap(), 1);
    assert_eq!(one.node.end_former_secrets(&Asker::NOBODY).unwrap(), 0);
    settle().await;
    assert_eq!(two.node.accepted_secrets(), [new]);
    // 3 has only the secret that was ended, so nobody answers it.
    assert!(three.reach(&one).await.is_err());
    assert_eq!(
        one.happened(),
        [
            Happening::SecretRotated,
            Happening::FormerSecretsEnded { count: 1 }
        ]
    );
}

// spec: MCON#rotation
// spec: MTRU#dormant-nodes
#[tokio::test(start_paused = true)]
async fn a_dormant_node_holds_no_former_secret_open() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER, DEVICE_MEMBER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = one.reach(&two).await.unwrap();
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    settle().await;
    connection.close();
    tokio::time::sleep(29 * DAY).await;
    assert_eq!(one.holds(), 2);
    tokio::time::sleep(2 * DAY).await;
    assert_eq!(one.holds(), 1);
    assert_eq!(one.standing(3), Standing::Trusted(DEVICE_MEMBER));
}

// spec: MCON#finding-peers
#[tokio::test(start_paused = true)]
async fn a_connected_node_announces_itself_each_week() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    let connect = async || {
        let connections = [one.reach(&two).await, three.reach(&two).await];
        settle().await;
        connections.map(Result::unwrap)
    };
    let connections = connect().await;
    let number = || three.node.announced(id(1)).unwrap().number;
    let before = number();
    for connection in connections {
        connection.close();
    }
    // It doesn't renew its mesh keys, which announces it as well, before this.
    tokio::time::sleep(7 * DAY - TICK).await;
    connect().await;
    assert_eq!(number(), before);
    tokio::time::sleep(3 * TICK).await;
    assert!(number() > before);
}

// spec: MTRU#devices-not-heard-from-for-a-year
#[tokio::test(start_paused = true)]
async fn an_announcement_undoes_an_entry_against_a_forgotten_device() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let forgotten = |counter| {
        Change::Statement(Signed::by(
            &identity(2),
            MESH,
            Content::Distrust(crate::statement::DistrustEntry {
                node: id(3),
                entries_kept: vec![],
                approvals_kept: vec![],
                last_heard: Some(AnnouncementNumber {
                    counter,
                    sequence: 0,
                }),
            }),
        ))
    };
    // 1 has heard nothing of the device, and 2 is connected to it.
    let one = mesh.start(Running::knowing(mesh.setup(1), [forgotten(0)]));
    assert_eq!(one.standing(3), Standing::Distrusted);
    let (two, three) = (mesh.node(2), mesh.node(3));
    three.reach(&two).await.unwrap();
    settle().await;
    one.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(one.standing(3), Standing::Trusted(DEVICE_MEMBER));
    assert_eq!(two.standing(3), Standing::Trusted(DEVICE_MEMBER));
    let undone = |what: &Happening| matches!(what, Happening::EntryUndone { .. });
    // It lapsed rather than being undone by a decision against its signer.
    assert!(!two.happened().iter().any(undone));

    let decided = one.state.snapshot().decisions;
    assert!(
        decided
            .values()
            .all(|decision| *decision == Decision::Accepted)
    );
}
