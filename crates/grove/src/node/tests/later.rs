//! What nodes make of statements that a later version signs, and pass on.

use super::{finding::minutes, versions::of_another_algorithm, *};
use crate::{
    key::node_id_of,
    testing::{admission_of_later_type, ending, limited_secret, renewed, signed_body, unknown},
};

/// How many statements have been sent over each of these nodes' connections.
fn passed_on<'a>(nodes: impl IntoIterator<Item = &'a Running>) -> Vec<usize> {
    let connections = nodes.into_iter().flat_map(|node| node.node.connections());
    connections
        .map(|connection| connection.passed_on())
        .collect()
}

impl Running {
    /// Those of these statements that it holds.
    fn holds_of(&self, signed: &[Signed]) -> BTreeSet<StatementId> {
        let changing = self.node.inner.changing.lock().unwrap();
        let ids = signed.iter().map(Signed::id);
        ids.filter(|id| changing.book.holds(*id)).collect()
    }
}

/// A membership statement with a field of this length that isn't known here.
fn admission_and_more(by: u8, of: u8, more: usize) -> Signed {
    let body = cbor::encode(|out| {
        out.map(5)?.u8(1)?.u8(4)?;
        out.u8(3)?.bytes(id(by).as_bytes())?;
        out.u8(4)?.array(1)?.map(2)?;
        out.u8(1)?.bytes(id(of).as_bytes())?.u8(2)?.u8(4)?;
        out.u8(5)?.array(0)?;
        out.u8(200)?.bytes(&vec![7; more]).map(drop)
    });
    signed_body(&identity(by), &body)
}

// spec: MWIR#held-statements
// spec: MWIR#unknown-kinds
#[tokio::test(start_paused = true)]
async fn nodes_that_hold_the_same_of_a_later_version_send_each_other_nothing() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_MEMBER]);
    let signer = identity(1);
    let all = [
        unknown(&signer, 1, 10),
        unknown(&identity(50), 1, 10),
        renewed(&signer, 1, 4, 0),
        limited_secret(&signer, 9),
        ending(&signer, &[77]),
        admission_of_later_type(&signer, 9),
        admission_and_more(1, 8, 100),
        // Of a node that is unread.
        admission(9, 10, DEVICE_MEMBER),
    ];
    let nodes = [1, 2, 3].map(|seed| {
        let known = all.iter().cloned().map(Change::Statement);
        mesh.start(mesh.setup(seed).knowing(known))
    });
    let [one, two, three] = &nodes;
    let connect = async || {
        for other in [two, three] {
            one.reach(other).await.unwrap();
        }
        settle().await;
    };
    // Each announces itself to the others at first.
    connect().await;
    for connection in one.node.connections() {
        connection.close();
    }
    settle().await;
    connect().await;
    minutes(2).await;
    assert_eq!(passed_on(&nodes), [0; 4]);
    for node in [one, two] {
        assert_eq!(node.holds_of(&all).len(), all.len());
    }

    // One more is the only one to be sent.
    one.takes_in(renewed(&signer, 1, 5, 0));
    one.node.inner.changed();
    settle().await;
    assert_eq!(passed_on([one]).iter().sum::<usize>(), 2);
    assert_eq!(passed_on([two, three]), [0, 0]);
}

// spec: MWIR#unknown-kinds
#[tokio::test(start_paused = true)]
async fn nodes_given_more_of_an_unknown_kind_than_they_keep_settle_on_the_same() {
    let mesh = Mesh::new(&[HOST_SIGNER; 4]);
    // Each begins with 64 of 160, some of which another has a later one of.
    let stranger = identity(50);
    let all: Vec<_> = (0..96)
        .map(|number| unknown(&stranger, number, 0))
        .chain((0..32).flat_map(|about| [1, 2].map(|n| renewed(&stranger, about, n, 0))))
        .collect();
    let nodes: Vec<_> = (1..=4)
        .map(|seed| {
            let from = usize::from(seed - 1);
            let known = all.iter().skip(from).step_by(4).take(40).cloned();
            mesh.start(mesh.setup(seed).knowing(known.map(Change::Statement)))
        })
        .collect();
    for (at, node) in nodes.iter().enumerate() {
        for other in &nodes[at + 1..] {
            node.reach(other).await.unwrap();
        }
    }
    minutes(5).await;
    let held = nodes[0].holds_of(&all);
    assert_eq!(held.len(), 64);
    for node in &nodes[1..] {
        assert_eq!(node.holds_of(&all), held);
    }
    let sent = passed_on(&nodes);
    assert_eq!(sent.len(), 12);
    assert!(sent.iter().sum::<usize>() > 64, "{sent:?}");
    minutes(10).await;
    assert_eq!(passed_on(&nodes), sent);

    // The same goes for when each of them comes again.
    for node in &nodes {
        let from = node.node.connections().remove(0);
        for signed in &all {
            node.node.inner.hear(vec![signed.clone()], &from);
        }
    }
    minutes(5).await;
    assert!(nodes.iter().all(|node| node.holds_of(&all) == held));
    assert_eq!(passed_on(&nodes), sent);
}

// spec: MWIR#signed-statements
// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn a_statement_as_long_as_any_may_be_reaches_a_third_node() {
    let mesh = Mesh::new(&[HOST_SIGNER; 4]);
    // Its signer is another that the third node has nothing else of.
    let rest = admission_and_more(4, 8, 100_000).statement.encoded().len() - 100_000;
    let long = admission_and_more(4, 8, 1_000_000 - rest);
    assert_eq!(long.statement.encoded().len(), 1_000_000);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&three).await.unwrap();
    one.takes_in(long.clone());
    one.reach(&two).await.unwrap();
    minutes(1).await;
    for node in [&two, &three] {
        assert!(
            node.holds_of(std::slice::from_ref(&long))
                .contains(&long.id())
        );
        assert!(node.node.standing(id(8)).trusted().is_some());
    }
}

// spec: MWIR#membership-statements
// spec: MWIR#unknown-fields
#[tokio::test(start_paused = true)]
async fn a_signer_is_revoked_whatever_else_the_statement_says() {
    for whole in [false, true] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, DEVICE_SIGNER]);
        let (one, two) = (mesh.node(1), mesh.node(2));
        two.takes_in(admission(3, 7, DEVICE_MEMBER));
        one.reach(&two).await.unwrap();
        settle().await;
        assert!(two.node.standing(id(7)).trusted().is_some());

        // It keeps 7, in a way that isn't known here.
        let body = cbor::encode(|out| {
            out.map(4 + u64::from(whole))?.u8(1)?.u8(4)?;
            out.u8(3)?.bytes(id(1).as_bytes())?;
            out.u8(4)?.array(1)?.map(2 + u64::from(!whole))?;
            out.u8(1)?.bytes(id(7).as_bytes())?.u8(2)?.u8(4)?;
            if !whole {
                out.i8(-1)?.u8(0)?;
            }
            out.u8(5)?.array(1)?.map(3)?;
            out.u8(1)?
                .bytes(id(3).as_bytes())?
                .u8(2)?
                .u8(3)?
                .u8(3)?
                .u8(2)?;
            if whole {
                out.i8(-1)?.u8(0)?;
            }
            Ok(())
        });
        let said = signed_body(&identity(1), &body);
        one.takes_in(said.clone());
        one.node.inner.changed();
        settle().await;
        for node in [&one, &two] {
            assert_eq!(node.holds_of(std::slice::from_ref(&said)).len(), 1);
            assert_eq!(node.node.standing(id(3)).trusted(), None, "{whole}");
            assert_eq!(node.node.standing(id(7)).trusted(), None, "{whole}");
        }
    }
}

// spec: MWIR#keys-and-identifiers
// spec: MWIR#unknown-kinds
// spec: MWIR#held-statements
#[tokio::test(start_paused = true)]
async fn a_false_copy_does_not_stand_in_for_a_statement_that_cannot_be_checked() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let key = of_another_algorithm(identity(5).public().encoded());
    let signer = node_id_of(&key);
    let body = cbor::encode(|out| {
        out.map(4)?.u8(1)?.u8(4)?;
        out.u8(3)?.bytes(signer.as_bytes())?;
        out.u8(4)?.array(0)?.u8(5)?.array(1)?.map(2)?;
        out.u8(1)?.bytes(id(3).as_bytes())?.u8(2)?.u8(1).map(drop)
    });
    let [false_copy, removal] = [&b"made up"[..], b"real"].map(|signature| {
        let statement = cbor::encode(|out| out.array(2)?.bytes(&body)?.bytes(signature).map(drop));
        Signed::decode(&encode_passed(Some(&key), &statement)).unwrap()
    });
    assert_ne!(false_copy.id(), removal.id());

    let knowing = [
        Change::Statement(Signed::by(
            &identity(1),
            Content::Membership(admits(signer, HOST_SIGNER)),
        )),
        Change::Statement(false_copy.clone()),
    ];
    let [one, two] = [1, 2].map(|seed| mesh.start(mesh.setup(seed).knowing(knowing.clone())));
    let three = mesh.node(3);
    let both = [false_copy, removal.clone()];
    one.takes_in(removal);
    assert_eq!(one.holds_of(&both).len(), 2);
    assert_eq!(two.holds_of(&both).len(), 1);
    // The one that it holds the same as is not to keep the other back.
    one.reach(&two).await.unwrap();
    settle().await;
    assert_eq!(two.holds_of(&both).len(), 2);
    two.reach(&three).await.unwrap();
    settle().await;
    assert_eq!(three.holds_of(&both).len(), 2);
}
