//! What is answered while a stolen device has made up more nodes than an answer
//! has room for.

use grove::{
    state::Contact,
    statement::{Reason, Removal},
};
use seedling_protocol::REQUEST_LIMIT;

use super::*;
use crate::store::tests::{byte_string, signed_as};

/// How many nodes a statement made up by the device names.
const EACH: usize = 64;

/// The seeds of the keys of another host, a device it let in, and the device
/// that is stolen.
const OTHER: u8 = 1;
const TABLET: u8 = 2;
const STOLEN: u8 = 3;

fn key(seed: u8) -> IdentityKey {
    IdentityKey::from_seed(&[seed; 32])
}

fn admits(nodes: impl IntoIterator<Item = (NodeId, NodeType)>) -> Membership {
    let mut said = Membership::default();
    let admits = nodes.into_iter().map(|(node, of)| Admission::new(node, of));
    said.admits = admits.collect();
    said
}

fn made_up(n: usize) -> NodeId {
    let mut bytes = [0; NodeId::LEN];
    bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
    NodeId::from_bytes(bytes)
}

/// A host in a mesh with another and its tablet, where the stolen device was
/// let in by what is `said`. The last that it made up has been connected with,
/// and it has removed the nodes `removed`.
async fn overrun(made: usize, removed: &[NodeId], said: impl FnOnce() -> Vec<Signed>) -> Host {
    let directory = TempDir::new().unwrap();
    let kept = files(&directory).begin(false).unwrap();
    let by =
        |key: &IdentityKey, said| Change::Statement(Signed::by(key, Content::Membership(said)));
    let other = admits([(key(OTHER).node_id(), NodeType::HOST_SIGNER)]);
    let tablet = admits([(key(TABLET).node_id(), NodeType::DEVICE_MEMBER)]);
    let said = said().into_iter().map(Change::Statement);
    let mut said: Vec<_> = said.collect();
    said.extend([
        by(&kept.keys[0], other),
        by(&key(OTHER), tablet),
        Change::Contact {
            node: made_up(made - 1),
            contact: Contact {
                last_connected: Some(SystemTime::now()),
                ..Contact::default()
            },
        },
    ]);
    let stolen = key(STOLEN);
    for n in 0..made / EACH {
        let nodes = (n * EACH..(n + 1) * EACH).map(|n| (made_up(n), NodeType::DEVICE_MEMBER));
        said.push(by(&stolen, admits(nodes)));
    }
    if !removed.is_empty() {
        let removes = removed.iter().copied();
        let removes = removes.map(|node| Removal::new(node, NodeType::DEVICE_MEMBER));
        let mut removing = Membership::default();
        removing.removes = removes.collect();
        said.push(by(&stolen, removing));
    }
    kept.store.save(&said, None).unwrap();
    drop(kept);
    let host = Host::on(directory);
    host.tell(json!({"sealed": false, "begun": true})).await;
    host
}

impl Host {
    /// Ask for something that has to fit in one answer.
    async fn asks<T: DeserializeOwned>(&self, method: &str, params: Value) -> T {
        let answer: Value = self.ask(method, params).await;
        let length = serde_json::to_vec(&answer).unwrap().len();
        assert!(length < REQUEST_LIMIT - 1_000, "{method}: {length}");
        assert!(length > REQUEST_LIMIT / 4, "{method}: {length}");
        serde_json::from_value(answer).unwrap()
    }
}

fn ids<'a>(nodes: impl IntoIterator<Item = &'a mesh::NodeSummary>) -> Vec<String> {
    nodes.into_iter().map(|node| node.node_id.clone()).collect()
}

/// See that everything is answered that says what the stolen device has done,
/// with what matters first, and give what removing it would do.
async fn is_answered(host: &Host, made: usize) -> mesh::Review {
    let [other, tablet, stolen] = [OTHER, TABLET, STOLEN].map(|seed| key(seed).node_id());
    let mut by_hosts = [tablet, stolen];
    by_hosts.sort();
    let first = [
        other,
        by_hosts[0],
        by_hosts[1],
        made_up(made - 1),
        made_up(0),
    ];
    let first = first.map(|node| node.to_string());

    let listed: mesh::NodesResult = host.asks("/mesh/nodes/list", Value::Null).await;
    assert_eq!(
        ids(listed.nodes.iter().take(5).map(|node| &node.node)),
        first
    );
    assert_eq!(listed.nodes.len() + listed.unlisted, made + 3);
    assert!(listed.nodes.len() > 5_000 && listed.unlisted > 0);

    host.ask::<Value>("/mesh/secret/rotate", Value::Null).await;
    let status: mesh::StatusResult = host.asks("/mesh/status", Value::Null).await;
    let behind = status.secret_behind.unwrap();
    assert_eq!(ids(behind.iter().take(5)), first);
    assert_eq!(
        behind.len() + status.secret_behind_unlisted.unwrap(),
        made + 3
    );

    let revoked = json!({"node": stolen.to_string(), "reason": "revoked"});
    host.asks("/mesh/removals/review", revoked).await
}

async fn removes(host: &Host, mut params: Value, left: &[NodeId]) {
    let review: mesh::Review = host.ask("/mesh/removals/review", params.clone()).await;
    params["review"] = json!(review.review);
    host.ask::<Value>("/mesh/removals/add", params).await;
    let listed = host.nodes().await;
    let mut left: Vec<_> = left.iter().map(NodeId::to_string).collect();
    left.sort();
    let mut now = ids(listed.iter().map(|node| &node.node));
    now.sort();
    assert_eq!(now, left);
}

// spec: MSHM#long-lists
// spec: MSHM#reviewing-a-removal
// spec: MSHM#removing-a-node
#[tokio::test]
async fn a_stolen_phone_that_made_up_nodes_is_seen_and_removed() {
    let phone = (key(STOLEN).node_id(), NodeType::DEVICE_SIGNER);
    // More than a list or a review has room for.
    let made = 200 * EACH;
    let host = overrun(made, &[], || {
        vec![Signed::by(
            &key(OTHER),
            Content::Membership(admits([phone])),
        )]
    })
    .await;
    let review = is_answered(&host, made).await;
    assert!(!review.node_is_unread);
    let met = made_up(made - 1);
    assert_eq!(review.admitted[0].node.node_id, met.to_string());
    assert_eq!(review.admitted.len() + review.admitted_unlisted, made);
    assert!(review.admitted.len() > 5_000 && review.admitted_unlisted > 0);

    // One that is left out can be kept all the same, and is then listed.
    let last = made_up(made - 2);
    let is_listed = |review: &mesh::Review| {
        let mut admitted = review.admitted.iter();
        admitted.any(|let_in| let_in.kept && let_in.node.node_id == last.to_string())
    };
    assert!(!is_listed(&review));
    let params = json!({
        "node": phone.0.to_string(), "reason": "revoked", "keep": [last.to_string()],
    });
    let kept: mesh::Review = host.asks("/mesh/removals/review", params.clone()).await;
    assert!(is_listed(&kept));
    assert_ne!(kept.review, review.review);
    removes(
        &host,
        params,
        &[key(OTHER).node_id(), key(TABLET).node_id(), last],
    )
    .await;

    let removed: mesh::RemovalsResult = host.asks("/mesh/removals/list", Value::Null).await;
    assert_eq!(removed.removals.len() + removed.unlisted, made);
}

// spec: MSHM#long-lists
// spec: MSHM#removing-a-node
// spec: MTRU#retired-and-revoked-signers
#[tokio::test]
async fn a_stolen_device_of_a_later_type_that_made_up_nodes_is_seen_and_removed() {
    let stolen = key(STOLEN).node_id();
    // More than any list has room for.
    let made = 400 * EACH;
    let host = overrun(made, &[], || {
        let node = [&[1][..], &byte_string(stolen.as_bytes())].concat();
        let admits = [&[4, 0x81, 0xa2][..], &node, &[2, 9]].concat();
        vec![Signed::decode(&signed_as(OTHER, 4, &[admits, vec![5, 0x80]])).unwrap()]
    })
    .await;
    let review = is_answered(&host, made).await;
    assert!(review.node_is_unread);
    assert!(review.admitted.is_empty() && review.removed.is_empty());
    assert_eq!(review.unread.len() + review.unread_unlisted, made);
    // It has all of the room, as the other lists are empty.
    let length = serde_json::to_vec(&review).unwrap().len();
    assert!(length > REQUEST_LIMIT * 9 / 10 && review.unread_unlisted > 0);
    let params = json!({"node": stolen.to_string(), "reason": "revoked"});
    removes(
        &host,
        params,
        &[key(OTHER).node_id(), key(TABLET).node_id()],
    )
    .await;
}

// spec: MSHM#reviewing-a-removal
// spec: MSHM#listing-removals
#[tokio::test]
async fn a_real_device_that_a_stolen_phone_removed_comes_before_those_it_made_up() {
    let phone = (key(STOLEN).node_id(), NodeType::DEVICE_SIGNER);
    let tablet = key(TABLET).node_id();
    let met = made_up(EACH - 1);
    let removed = [made_up(0), met, tablet];
    let host = overrun(EACH, &removed, || {
        vec![Signed::by(
            &key(OTHER),
            Content::Membership(admits([phone])),
        )]
    })
    .await;
    let in_order = [tablet, met, made_up(0)].map(|node| node.to_string());
    let removals: mesh::RemovalsResult = host.ask("/mesh/removals/list", Value::Null).await;
    assert_eq!(
        ids(removals.removals.iter().map(|held| &held.node)),
        in_order
    );
    let revoked = json!({"node": phone.0.to_string(), "reason": "revoked"});
    let review: mesh::Review = host.ask("/mesh/removals/review", revoked.clone()).await;
    assert_eq!(
        ids(review.removed.iter().map(|dropped| &dropped.node)),
        in_order
    );
    removes(&host, revoked, &[key(OTHER).node_id()]).await;
    let removals: mesh::RemovalsResult = host.ask("/mesh/removals/list", Value::Null).await;
    let listed = ids(removals.removals.iter().map(|held| &held.node));
    let mut let_in = [phone.0, tablet].map(|node| node.to_string());
    let_in.sort();
    assert_eq!(listed[..2], let_in);
    assert_eq!(listed[2], met.to_string());
}

// spec: MSHM#long-lists
// spec: MSHM#listing-removals
#[tokio::test]
async fn the_choices_of_several_removals_share_the_room() {
    let hosts = [OTHER, STOLEN].map(|seed| (key(seed).node_id(), NodeType::HOST_SIGNER));
    // Each removes the other, and the nodes made up hang on both.
    let said = || {
        let says = |seed, said| Signed::by(&key(seed), Content::Membership(said));
        let removes = |(node, of)| {
            let mut removing = Membership::default();
            removing.removes = vec![Removal {
                reason: Some(Reason::Revoked),
                ..Removal::new(node, of)
            }];
            removing
        };
        vec![
            says(OTHER, admits([hosts[1]])),
            says(OTHER, removes(hosts[1])),
            says(STOLEN, removes(hosts[0])),
        ]
    };
    // More than there is room for to be listed twice.
    let made = 400 * EACH;
    let host = overrun(made, &[], said).await;
    let held: mesh::RemovalsResult = host.asks("/mesh/removals/list", Value::Null).await;
    assert_eq!((held.removals.len(), held.unlisted), (2, 0));
    for removal in &held.removals {
        assert_eq!(removal.state, mesh::RemovalState::Pending);
        let listed = removal.keep.len() + removal.undo.len();
        assert!(listed + removal.choices_unlisted >= made);
        assert!(removal.choices_unlisted > 0);
        assert!(listed > made * 9 / 10, "{listed}");
    }
}
