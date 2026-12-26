use super::*;
use crate::{address::MeshName, trust::EntryState};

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
    assert_eq!(before.admitted_by, None, "it began the mesh");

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
    assert_eq!(let_in.admitted_by, Some(id(1)));
    assert!(!let_in.admitted_by_distrusted);
    assert!(two.node.peers().iter().all(|peer| peer.node != id(2)));
}

// spec: MTRU#nodes-let-in-by-a-distrusted-signer
#[tokio::test(start_paused = true)]
async fn a_peer_let_in_by_a_distrusted_signer_is_marked() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut saved = admitted(&[1], MESH, &mesh.nodes);
    // The second host let in a fourth, and the third approves it as well.
    saved.apply(&approval(2, 4, HOST_SIGNER, MESH));
    saved.apply(&Change::Statement(Signed::by(
        &identity(3),
        MESH,
        Content::Approval(Approval {
            node: id(4),
            node_type: HOST_SIGNER,
            admitted_by: id(2),
        }),
    )));
    let one = mesh.restored(1, saved);
    assert_eq!(seen(&one, 4).admitted_by, Some(id(2)));
    assert!(!seen(&one, 4).admitted_by_distrusted);

    one.distrust(2);
    let marked = seen(&one, 4);
    assert_eq!(marked.admitted_by, Some(id(2)));
    assert!(marked.admitted_by_distrusted);
    assert!(!seen(&one, 3).admitted_by_distrusted);
}

// spec: MSHM#statements
#[tokio::test(start_paused = true)]
async fn an_entry_shows_its_state_and_who_applied_it() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&one).await.unwrap();
    three.reach(&one).await.unwrap();
    settle().await;

    let entry = one.distrust(3);
    settle().await;
    let entry_on = |running: &Running| {
        let entries = running.node.entries();
        entries.into_iter().find(|held| held.entry == entry)
    };
    let applied = entry_on(&one).unwrap();
    assert_eq!(applied.state, EntryState::Applied);
    assert_eq!((applied.node, applied.signer), (id(3), id(1)));
    assert_eq!(applied.applied_by, [id(1)]);
    assert_eq!(entry_on(&two).unwrap().state, EntryState::Pending);
    // It is told why only once it asks to be let back in.
    // spec: MWIR#untrusted-nodes
    let connection = three.reach(&one).await.unwrap();
    assert_eq!(connection.closed().await, End::Refused);
    assert_eq!(entry_on(&three).unwrap().state, EntryState::AgainstSelf);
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
    for running in [&one, &two] {
        let about = running.node.about(id(2));
        assert_eq!(about.description.unwrap().as_str(), "Kiribati central");
        assert_eq!(about.node_type, Some(HOST_MEMBER));
        assert!(!about.dormant);
    }
    assert_eq!(one.node.about(id(9)), About::default());
}
