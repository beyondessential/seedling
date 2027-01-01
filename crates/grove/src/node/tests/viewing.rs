use super::*;
use crate::{
    address::MeshName,
    cbor,
    statement::Removal,
    testing::{admission_of_later_type, signed_body},
};

fn seen(running: &Running, seed: u8) -> Peer {
    let peers = running.node.peers();
    peers
        .into_iter()
        .find(|peer| peer.node == id(seed))
        .unwrap()
}

// spec: MSHM#listing-nodes
#[tokio::test(start_paused = true)]
async fn a_peer_shows_how_it_is_reached_and_who_let_it_in() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let (one, two) = (mesh.node(1), mesh.node(2));

    let before = seen(&two, 1);
    assert_eq!(before.route, Route::None);
    assert_eq!(before.last_connected, None);
    assert_eq!(before.last_heard, None);
    assert_eq!(before.admitted_by, id(2));

    let connection = two.reach(&one).await.unwrap();
    settle().await;
    let open = seen(&two, 1);
    assert_eq!(open.route, Route::Direct);
    assert!(open.last_heard.is_some());

    connection.close();
    settle().await;
    let idle = seen(&two, 1);
    assert_eq!(idle.route, Route::Idle);
    assert!(idle.last_connected.is_some());

    let let_in = seen(&two, 3);
    assert_eq!(let_in.admitted_by, id(1));
    assert!(!let_in.admitted_by_revoked);
    assert!(two.node.peers().iter().all(|peer| peer.node != id(2)));
}

// spec: MTRU#revoking-a-signer
#[tokio::test(start_paused = true)]
async fn a_peer_let_in_by_a_revoked_signer_is_marked() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut saved = admitted(&[1], &mesh.nodes);
    saved.apply(&Change::Statement(admission(2, 4, HOST_SIGNER)));
    let one = mesh.restored(1, saved);
    assert_eq!(seen(&one, 4).admitted_by, id(2));
    assert!(!seen(&one, 4).admitted_by_revoked);

    let choices = Choices {
        reason: Some(Reason::Revoked),
        keep: [id(4)].into(),
        ..Choices::default()
    };
    let removed = one.node.remove(id(2), &choices, &Asker::NOBODY, |_| true);
    removed.unwrap();
    let marked = seen(&one, 4);
    assert_eq!(marked.admitted_by, id(1));
    assert!(marked.admitted_by_revoked);
    assert!(!seen(&one, 3).admitted_by_revoked);
}

/// A stolen device of a later type could otherwise admit every server and have each of them marked.
// spec: MTRU#revoking-a-signer
#[tokio::test(start_paused = true)]
async fn a_peer_that_a_removed_unread_node_admitted_is_not_marked() {
    // A device signer's, with a field that is not known here.
    let limited = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(4)?;
        out.u8(3)?.bytes(id(2).as_bytes())?;
        out.u8(4)?
            .array(1)?
            .map(3)?
            .u8(1)?
            .bytes(id(5).as_bytes())?;
        out.u8(2)?.u64(DEVICE_SIGNER.number())?.i8(-9)?.u8(1)?;
        out.u8(5)?.array(0).map(drop)
    });
    let (revoked, retired) = (Some(Reason::Revoked), Some(Reason::Retired));
    for (unread, reasons) in [
        (
            admission_of_later_type(&identity(2), 5),
            &[None, revoked, retired][..],
        ),
        (signed_body(&identity(2), &limited), &[revoked, retired]),
    ] {
        for &reason in reasons {
            let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
            let mut saved = admitted(&[1], &mesh.nodes);
            saved.apply(&Change::Statement(unread.clone()));
            saved.apply(&Change::Statement(admission(5, 3, HOST_SIGNER)));
            let one = mesh.restored(1, saved);
            assert!(seen(&one, 5).unread);
            let choices = Choices {
                reason,
                ..Choices::default()
            };
            let removed = one.node.remove(id(5), &choices, &Asker::NOBODY, |_| true);
            removed.unwrap();
            assert!(!seen(&one, 3).admitted_by_revoked);
            let again = mesh.restored(1, one.state.snapshot());
            assert!(!seen(&again, 3).admitted_by_revoked);
        }
    }
}

/// A later version can have a node admitted in an old form as well as in a new one.
// spec: MTRU#revoking-a-signer
#[tokio::test(start_paused = true)]
async fn a_peer_let_in_by_a_revoked_signer_is_marked_though_another_admits_the_signer_unreadably() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let mut saved = admitted(&[1], &mesh.nodes);
    saved.apply(&Change::Statement(admission(1, 5, DEVICE_SIGNER)));
    saved.apply(&Change::Statement(admission_of_later_type(&identity(2), 5)));
    saved.apply(&Change::Statement(admission(5, 6, DEVICE_MEMBER)));
    let one = mesh.restored(1, saved);
    let choices = Choices {
        reason: Some(Reason::Revoked),
        keep: [id(6)].into(),
        ..Choices::default()
    };
    let removed = one.node.remove(id(5), &choices, &Asker::NOBODY, |_| true);
    removed.unwrap();
    assert!(seen(&one, 6).admitted_by_revoked);
}

// spec: MSHM#long-lists
#[tokio::test(start_paused = true)]
async fn a_node_that_a_device_lets_in_is_told_from_one_that_a_host_does() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let mut saved = admitted(&[1], &mesh.nodes);
    let removal = Membership {
        removes: vec![Removal::new(id(7), DEVICE_MEMBER)],
        ..Membership::default()
    };
    for said in [
        admission(2, 3, DEVICE_SIGNER),
        admission(3, 4, DEVICE_MEMBER),
        admission_of_later_type(&identity(2), 5),
        admission(5, 6, HOST_SIGNER),
        admission(2, 7, DEVICE_MEMBER),
        Signed::by(&identity(3), Content::Membership(removal)),
    ] {
        saved.apply(&Change::Statement(said));
    }
    let one = mesh.restored(1, saved);
    let bearings = one.node.bearings((2..=7).map(id));
    for (node, trusted, by_host) in [
        (2, true, true),
        (3, true, true),
        (4, true, false),
        (5, false, true),
        (6, false, false),
        (7, false, true),
    ] {
        let bearing = bearings[&id(node)];
        assert_eq!(bearing.trusted, trusted, "{node}");
        assert_eq!(bearing.by_host, by_host, "{node}");
        assert!(!bearing.met, "{node}");
    }
    mesh.node(2).reach(&one).await.unwrap();
    settle().await;
    assert!(one.node.bearings([id(2)])[&id(2)].met);
}

// spec: MSHM#listing-removals
#[tokio::test(start_paused = true)]
async fn a_removal_shows_its_state_and_who_made_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&one).await.unwrap();
    three.reach(&one).await.unwrap();
    settle().await;

    one.remove(3);
    settle().await;
    let only = |running: &Running| {
        let mut removals = running.node.removals();
        assert_eq!(removals.len(), 1);
        removals.remove(0)
    };
    let expected = HeldRemoval {
        node: id(3),
        state: RemovalState::Removed,
        signers: vec![id(1)],
        reason: Some(Reason::Revoked),
        choices: Choices::default(),
    };
    assert_eq!(only(&one), expected);
    let pending = only(&two);
    assert_eq!(pending.state, RemovalState::Pending);
    assert_eq!(pending.choices.reason, Some(Reason::Revoked));
    // It is told why only once it asks to be let back in.
    // spec: MWIR#untrusted-nodes
    let connection = three.reach(&one).await.unwrap();
    assert_eq!(connection.closed().await, End::Refused);
    assert_eq!(only(&three).state, RemovalState::Own);
}

// spec: MSHM#shared-forms
#[tokio::test(start_paused = true)]
async fn a_node_is_found_by_its_name_and_described() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_MEMBER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    assert_eq!(one.node.about(id(2)).description, None);
    two.node
        .announce(Announces {
            description: Some("Kiribati central".parse().unwrap()),
            ..Announces::default()
        })
        .unwrap();
    two.reach(&one).await.unwrap();
    settle().await;

    assert_eq!(one.node.named(MeshName::of(id(2))), [id(2)]);
    assert_eq!(one.node.named(MeshName::of(id(9))), []);
    assert_eq!(
        [1, 2, 9].map(|of| one.node.holds(id(of))),
        [true, true, false]
    );
    for running in [&one, &two] {
        let about = running.node.about(id(2));
        assert_eq!(about.description.unwrap().as_str(), "Kiribati central");
        assert_eq!(about.node_type, Some(HOST_MEMBER));
        assert!(!about.dormant);
    }
    assert_eq!(one.node.about(id(9)), About::default());
}

// spec: MSHM#listing-nodes
// spec: MTRU#unread-node
#[tokio::test(start_paused = true)]
async fn another_identity_of_a_node_is_no_unread_peer_of_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let mut saved = admitted(&[1, 5], &mesh.nodes);
    for of in [5, 6] {
        let admission = admission_of_later_type(&identity(2), of);
        saved.apply(&Change::Statement(admission));
    }
    let mut setup = mesh.setup(1);
    setup.seeds = vec![1, 5];
    setup.state = Arc::new(MemoryState::new(saved));
    let one = mesh.start(setup);

    let peers: BTreeSet<_> = one.node.peers().iter().map(|peer| peer.node).collect();
    assert_eq!(peers, [id(2), id(6)].into());
    assert!(one.node.is_unread(id(6)) && !one.node.is_unread(id(5)));
    assert!(one.node.holds(id(6)) && one.node.holds(id(5)));
    let behind: BTreeSet<_> = one.node.nodes_behind().into_iter().collect();
    assert_eq!(behind, [id(2), id(6)].into());

    let removed = Choices {
        reason: Some(Reason::Revoked),
        ..Choices::default()
    };
    let review = one.node.review(id(2), &removed).unwrap();
    assert_eq!(review.unread, [id(6)]);
}
