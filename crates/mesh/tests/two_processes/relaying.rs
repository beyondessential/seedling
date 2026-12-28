//! Two hosts with no way to each other but through a third.

use super::*;

/// Which way one host has to another, and through whom.
async fn way(host: &Host<'_>, to: &str) -> (mesh::Route, Vec<String>) {
    let nodes = host.nodes().await;
    let node = nodes.into_iter().find(|node| node.node.node_id == to);
    let node = node.expect("a node it knows of");
    let relays = node.relays.into_iter().map(|relay| relay.node_id);
    (node.route, relays.collect())
}

async fn relayed(host: &Host<'_>) -> Vec<mesh::RelayedPair> {
    host.until_read().await;
    host.ask("/mesh/relaying/list", Value::Null).await
}

fn told(relaying: Value) -> Value {
    json!({"sealed": false, "begun": true, "relaying": relaying})
}

// spec: MSHM#listing-nodes
// spec: MSHM#listing-what-is-relayed
// spec: MPRC#relayed-amounts
// spec: MPRC#direction
#[tokio::test]
async fn a_third_host_relays_for_two_that_are_apart() {
    let Some(link) = Link::made(APART) else {
        return;
    };
    let (a, b, mut c) = tokio::join!(
        Host::new(&link, "a"),
        Host::new(&link, "b"),
        Host::new(&link, "c")
    );
    admit(&c, &a).await;
    admit(&c, &b).await;
    let (first, second, relay) = (a.id().await, b.id().await, c.id().await);
    let through = (mesh::Route::Relayed, vec![relay]);
    a.until("the other is reached through the relay", async |host| {
        way(host, &second).await == through
    })
    .await;
    b.until("the first is reached through the relay", async |host| {
        way(host, &first).await == through
    })
    .await;
    assert_eq!(way(&c, &first).await.0, mesh::Route::Direct);

    let pairs = relayed(&c).await;
    let [pair] = &pairs[..] else {
        panic!("one pair and not {pairs:?}");
    };
    let mut nodes = pair.nodes.each_ref().map(|node| &node.node_id);
    nodes.sort();
    let mut expected = [&first, &second];
    expected.sort();
    assert_eq!(nodes, expected);
    assert_eq!(pair.usage, mesh::PathUse::InUse);
    assert!(pair.carried > 0 && pair.rate > 0, "{pair:?}");
    let relaying = c.status().await.relaying.unwrap();
    assert!(relaying.settings.enabled && relaying.settings.limit.is_none());
    assert!(relaying.rate > 0);
    assert!(relayed(&a).await.is_empty());

    c.stop("TERM");
    a.until("there is no way to the other", async |host| {
        way(host, &second).await.0 == mesh::Route::None
    })
    .await;
    c.start().await;
    a.until("the relay is back", async |host| {
        way(host, &second).await == through
    })
    .await;
    c.until("what it carried before is still counted", async |host| {
        let pairs = relayed(host).await;
        pairs.first().is_some_and(|now| now.carried > pair.carried)
    })
    .await;

    let off = json!({"enabled": false, "limit": 10_000_000});
    c.ask::<Value>("/process/tell", told(off)).await;
    for (host, other) in [(&a, &second), (&b, &first)] {
        host.until("nobody relays any more", async |host| {
            way(host, other).await.0 == mesh::Route::None
        })
        .await;
    }
    assert!(relayed(&c).await.is_empty());
    // Nobody tells it anything this time.
    c.stop("KILL");
    c.start().await;
    c.until("it is connected to both", async |host| {
        let nodes = host.nodes().await;
        nodes.len() == 2 && nodes.iter().all(|n| n.route == mesh::Route::Direct)
    })
    .await;
    let relaying = c.status().await.relaying.unwrap();
    assert!(!relaying.settings.enabled);
    assert_eq!(relaying.settings.limit, Some(10_000_000));
    assert!(relayed(&c).await.is_empty());
    assert_eq!(way(&a, &second).await.0, mesh::Route::None);

    let on = json!({"enabled": true, "limit": null});
    c.ask::<Value>("/process/tell", told(on)).await;
    a.until("the relay is on again", async |host| {
        way(host, &second).await == through
    })
    .await;
}
