//! How statements spread, and what a node makes of them.

use super::*;
use crate::state::Happening;

impl Running {
    fn standing(&self, seed: u8) -> Standing {
        self.node.standing(id(seed))
    }

    fn removal(&self, seed: u8) -> Option<RemovalState> {
        let removals = self.node.removals().into_iter();
        let mut held = removals.filter(|removal| removal.node == id(seed));
        held.next().map(|removal| removal.state)
    }

    /// The nodes that `by` has admitted, as far as this node knows.
    fn admitted_by(&self, by: u8) -> Vec<NodeId> {
        let changing = self.node.inner.changing.lock().unwrap();
        let admissions = changing.book.statements().admissions_by(id(by));
        let mut admitted: Vec<_> = admissions.map(|(_, said)| said.node).collect();
        admitted.sort();
        admitted
    }

    fn happened(&self) -> Vec<Happening> {
        let happened = self.state.snapshot().happened;
        happened.into_iter().map(|(what, _)| what).collect()
    }
}

// spec: MWIR#untrusted-nodes
// spec: MTRU#passing-on-statements
#[tokio::test(start_paused = true)]
async fn a_host_reaches_one_that_has_never_heard_of_it() {
    // 1 admitted 2 and 3, and only told each of itself. It is switched off.
    for (from, to) in [(2, 3), (3, 2)] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
        let two = mesh.start(mesh.setup_with(2, &[(2, HOST_SIGNER)]));
        let three = mesh.start(mesh.setup_with(3, &[(3, DEVICE_MEMBER)]));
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
    }
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn an_acceptor_shows_a_stranger_none_of_its_admissions() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let one = mesh.node(1);
    let stranger = mesh.stranger(9);
    assert!(stranger.reach(&one).await.is_err());
    settle().await;
    assert_eq!(stranger.admitted_by(1), []);
    assert_eq!(stranger.standing(2), Standing::Unknown);
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn nothing_but_membership_statements_is_taken_from_a_node_not_yet_trusted() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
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
    let departure = Membership::departure(id(2), HOST_SIGNER);
    let departure = Statement::sign(&identity(2), Content::Membership(departure));
    let vouching = admission(9, 7, HOST_SIGNER);
    let passed = |seed, statement: &Statement| {
        encode_passed(Some(identity(seed).public().encoded()), statement.encoded())
    };
    let _stream = send_stream(
        &connection,
        &[
            vec![2],
            passed(1, &signed_secret(1, 1)),
            passed(2, &departure),
            passed(9, &vouching.statement),
        ],
    )
    .await;
    settle().await;
    assert_eq!(one.holds(), 1);
    // Whoever passes it on, it is the word of the node that signed it.
    assert_eq!(one.standing(2), Standing::Departed);
    let held = one.state.snapshot().statements;
    assert!(held.contains_key(&vouching.id()));
    assert_eq!(one.standing(7), Standing::Unknown);
    assert!(calling.await.unwrap().is_err());
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn a_removed_node_is_handed_what_removes_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.remove(2);
    for from_one in [false, true] {
        let refused = match from_one {
            true => one.reach(&two).await.map(drop),
            false => two.reach(&one).await.map(drop),
        };
        settle().await;
        assert!(from_one <= refused.is_err());
        assert!(two.node.connections().is_empty());
        assert_eq!(two.removal(2), Some(RemovalState::Own));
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
            let said = admits(NodeId::from_bytes(node), DEVICE_MEMBER);
            Change::Statement(Signed::by(&key, Content::Membership(said)))
        })
        .collect();
    let one = mesh.start(mesh.setup(1).knowing(members));
    let (two, three) = (mesh.node(2), mesh.node(3));
    // A device is not sent the admissions of other members, and a host is.
    one.reach(&two).await.unwrap();
    one.reach(&three).await.unwrap();
    settle().await;
    assert_eq!(two.admitted_by(1).len(), MEMBERS + 2);
    assert_eq!(three.admitted_by(1).len(), 2);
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
        // Finding out what the link can carry takes a third of this.
        assert!(sent < 80_000, "{sent} bytes to agree on everything");
        let compared = connection.compared().borrow().clone();
        assert_eq!(*compared.listed.unwrap(), held::Buckets::default());
        connection.close();
        settle().await;
    }

    // One more is all that is sent.
    one.takes_in(admission(1, 9, DEVICE_MEMBER));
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
    let two = mesh.start(mesh.setup_with(2, &[(2, HOST_SIGNER)]));
    let inner = &two.node.inner;
    let tls = inner.handshake(two.id(), None).client();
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
    // Two admissions and an announcement at least, of over 3 KB each.
    assert!(connection.stats().udp_rx.bytes > received + 9_000);
}

// spec: MTRU#removing-a-host-node
// spec: MSHM#dismissing-a-removal
#[tokio::test(start_paused = true)]
async fn the_removal_of_a_host_waits_for_each_operator() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let nodes = [mesh.node(1), mesh.node(2), mesh.node(3)];
    let [one, two, three] = &nodes;
    two.reach(one).await.unwrap();
    three.reach(two).await.unwrap();
    settle().await;

    one.remove(3);
    settle().await;
    assert_eq!(one.removal(3), Some(RemovalState::Removed));
    assert_eq!(two.removal(3), Some(RemovalState::Pending));
    assert_eq!(three.removal(3), Some(RemovalState::Own));
    assert_eq!(three.node.connections().len(), 1, "2 still trusts it");
    let pending = |what: &Happening| matches!(what, Happening::RemovalPending { .. });
    for (node, times) in [(two, 1), (three, 0)] {
        let happened = node.happened();
        assert_eq!(happened.iter().filter(|what| pending(what)).count(), times);
    }

    two.node.dismiss(id(3), &Asker::NOBODY).unwrap();
    assert_eq!(two.removal(3), Some(RemovalState::Dismissed));
    assert!(two.node.dismiss(id(3), &Asker::NOBODY).is_err());
    let asked_by = Asker(Some("an operator".into()));
    let choices = two.node.removals()[0].choices.clone();
    let confirm = |expected| two.node.remove(id(3), &choices, &asked_by, |_| expected);
    assert!(matches!(confirm(false), Err(ChangeError::Outdated)));
    assert_eq!(two.removal(3), Some(RemovalState::Dismissed));
    confirm(true).unwrap();
    settle().await;
    assert_eq!(two.standing(3), Standing::Removed);
    assert!(three.node.connections().is_empty());
    let happened = two.state.snapshot().happened;
    let removed = happened
        .into_iter()
        .find(|(what, _)| matches!(what, Happening::NodeRemoved { node, .. } if *node == id(3)));
    assert_eq!(removed.unwrap().1, asked_by);
    // Each of them removes it only on the word of its own operator.
    assert_eq!(one.node.removals()[0].signers, [id(1), id(2)]);
}

// spec: MTRU#departure
// spec: MSHM#leaving
#[tokio::test(start_paused = true)]
async fn a_node_that_leaves_says_so_and_begins_again() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER, HOST_MEMBER]);
    let let_in = Change::Statement(admission(2, 30, DEVICE_MEMBER));
    let two = mesh.start(mesh.setup(2).knowing([let_in]));
    let (one, three) = (mesh.node(1), mesh.node(3));
    two.reach(&one).await.unwrap();
    one.reach(&three).await.unwrap();
    settle().await;
    assert_eq!(three.standing(30), Standing::Trusted(DEVICE_MEMBER));

    let left = two.node.leave(id(20), true, &Asker::NOBODY).await;
    assert_eq!(left.unwrap().told, Some(vec![id(1)]));
    settle().await;
    for node in [&one, &three] {
        assert_eq!(node.standing(2), Standing::Departed);
        // spec: MTRU#taking-over
        assert_eq!(node.standing(30), Standing::Trusted(DEVICE_MEMBER));
        assert!(node.admitted_by(node.host).contains(&id(30)));
    }
    assert_eq!(one.node.connections().len(), 1);

    let saved = two.state.snapshot();
    assert_eq!(saved.identities, [id(20)]);
    assert_eq!(saved.secrets.len(), 1);
    assert_ne!(saved.secrets[0].secret, first_secret());
    assert!(saved.announcements.is_empty() && saved.statements.is_empty());
    assert_eq!(
        saved.happened,
        [(
            Happening::Left {
                node: id(20),
                previous: Some(id(2)),
            },
            Asker::NOBODY
        )]
    );
    let mut setup = mesh.setup(20);
    setup.state = two.state.clone();
    let again = mesh.start(setup);
    assert_eq!(again.standing(20), Standing::Trusted(HOST_SIGNER));

    // With nobody to hear it, it leaves all the same.
    let alone = mesh.node(4);
    let left = alone.node.leave(id(21), true, &Asker::NOBODY).await;
    assert_eq!(left.unwrap().told, Some(vec![]));
}

// spec: MIDN#several-identities
#[tokio::test(start_paused = true)]
async fn an_identity_is_made_primary_or_given_up_with_no_connection_dropped() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let several = {
        let mut setup = mesh.setup(2);
        setup.seeds = vec![2, 3];
        setup.state = Arc::new(MemoryState::new(admitted(&[2, 3], &mesh.nodes)));
        let let_in = Change::Statement(admission(2, 30, DEVICE_MEMBER));
        mesh.start(setup.knowing([let_in]))
    };
    several.remove(4);
    let one = mesh.node(1);
    several.reach(&one).await.unwrap();
    one.node.connect(Some(id(3)), &several.at()).await.unwrap();
    settle().await;
    assert_eq!(one.node.connections().len(), 2);

    // It goes on trusting, and not trusting, the same nodes throughout.
    let unchanged = || {
        assert_eq!(several.standing(1), Standing::Trusted(HOST_SIGNER));
        assert_eq!(several.standing(4), Standing::Removed);
        assert_eq!(several.standing(30), Standing::Trusted(DEVICE_MEMBER));
    };
    several.node.make_primary(id(3), &Asker::NOBODY).unwrap();
    assert_eq!(several.node.identities(), [id(3), id(2)]);
    unchanged();
    settle().await;
    assert_eq!(one.node.connections().len(), 2);
    let connection = several.reach(&one).await.unwrap();
    assert_eq!(connection.local(), id(3));

    let give_up = |seed| several.node.give_up(id(seed), true, &Asker::NOBODY);
    assert!(give_up(3).await.is_err());
    let left = give_up(2).await.unwrap();
    assert_eq!(left.told, Some(vec![id(1)]));
    unchanged();
    settle().await;
    assert_eq!(one.standing(2), Standing::Departed);
    assert_eq!(one.standing(3), Standing::Trusted(HOST_SIGNER));
    assert_eq!(one.standing(30), Standing::Trusted(DEVICE_MEMBER));
    assert!(
        one.node
            .connections()
            .iter()
            .all(|open| open.peer() == id(3))
    );
    assert_eq!(several.state.snapshot().identities, [id(3)]);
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
async fn a_connection_says_by_its_code_how_it_ended() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let mut one = one;
    for (code, end) in [
        (1u32, End::Refused),
        (2, End::OutOfUse),
        (3, End::Again),
        (0, End::Lost),
        (4, End::Incompatible),
        (5, End::Lost),
        (1000, End::Lost),
    ] {
        let connection = two.reach(&one).await.unwrap();
        one.connected().await.quic().close(code.into(), b"");
        assert_eq!(connection.closed().await, end);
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
#[tokio::test(start_paused = true)]
async fn a_secret_that_was_ended_goes_even_if_the_node_stopped_just_then() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let one = mesh.node(1);
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    let mut saved = one.state.snapshot();
    one.node.end_former_secrets(&Asker::NOBODY).unwrap();
    // The ending is saved before the secret goes.
    for (_, statement) in one.state.snapshot().statements.into_values() {
        saved.apply(&Change::Statement(statement));
    }
    assert_eq!(saved.secrets.len(), 2);
    drop(one);
    assert_eq!(mesh.restored(1, saved).holds(), 1);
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

// spec: MWIR#signed-statements
// spec: MTRU#departure
#[tokio::test(start_paused = true)]
async fn an_identity_that_was_leaving_already_signs_its_departure_no_second_time() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let said = Membership::departure(id(2), HOST_SIGNER);
    let departure = Signed::by(&identity(2), Content::Membership(said.clone()));
    let several = {
        let mut setup = mesh.setup(3);
        setup.seeds = vec![3, 2];
        setup.state = Arc::new(MemoryState::new(admitted(&[3, 2], &mesh.nodes)));
        mesh.start(setup.knowing([Change::Statement(departure.clone())]))
    };
    let one = mesh.node(1);
    several.reach(&one).await.unwrap();
    let left = several.node.give_up(id(2), true, &Asker::NOBODY).await;
    assert_eq!(left.unwrap().told, Some(vec![id(1)]));
    settle().await;
    for node in [&several, &one] {
        let held = node.state.snapshot().statements.into_values();
        let held = held.map(|(_, signed)| signed);
        let departures = held.filter(|signed| signed.statement.membership() == Some(&said));
        assert_eq!(
            departures.collect::<Vec<_>>(),
            std::slice::from_ref(&departure)
        );
    }
}

// spec: MWIR#signed-statements
// spec: MCON#rotation
#[tokio::test(start_paused = true)]
async fn secrets_that_have_been_ended_are_not_ended_again() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let one = mesh.node(1);
    one.node.rotate_secret(&Asker::NOBODY).unwrap();
    // It has been saved, and the secret hasn't gone yet.
    let secrets = vec![first_secret().id()];
    let ending = Signed::by(
        &identity(1),
        Content::SecretEnding(SecretEnding { secrets }),
    );
    one.takes_in(ending.clone());
    assert_eq!(one.holds(), 2);
    assert_eq!(one.node.end_former_secrets(&Asker::NOBODY).unwrap(), 1);
    assert_eq!(one.holds(), 1);
    let held = one.state.snapshot().statements.into_values();
    let is_ending = |signed: &Signed| {
        let content = signed.statement.regardless_of_limits();
        matches!(content, Content::SecretEnding(_))
    };
    let endings = held.map(|(_, signed)| signed).filter(is_ending);
    assert_eq!(endings.collect::<Vec<_>>(), [ending]);
}
