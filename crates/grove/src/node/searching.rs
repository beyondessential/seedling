//! Searching a mesh for the services that its nodes offer.

use std::{sync::Arc, time::Duration};

use futures_util::{
    FutureExt, StreamExt,
    future::{BoxFuture, ready},
    stream::FuturesUnordered,
};
use tokio::time::{Instant, timeout_at};

use super::{Node, services::WhileSought};
use crate::{
    id::NodeId,
    service::{Offered, Wanted},
};

/// How long a node that is searched has to answer, the time taken to reach it
/// included.
// spec: MSVC#nodes-that-could-not-be-asked
const SEARCH_LIMIT: Duration = Duration::from_secs(10);

/// What came of one node that a search was to ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Searched {
    /// Which of the services looked for this node can use there.
    Offers(NodeId, Vec<Offered>),
    /// It could not be asked, so what it offers isn't known.
    // spec: MSVC#nodes-that-could-not-be-asked
    NotAsked(NodeId),
}

/// A search of the mesh, which asks nothing more once this is dropped, and
/// nothing while nobody waits for the [next](Self::next) answer.
// spec: MSVC#searches
pub struct Search {
    node: Node,
    wanted: Arc<Wanted>,
    includes_devices: bool,
    devices_are_left: bool,
    asking: FuturesUnordered<BoxFuture<'static, Searched>>,
}

impl Node {
    /// Look for services among those of the hosts, and then of the devices too
    /// where `devices` is given and this node is a host.
    // spec: MSVC#searches
    pub fn search(&self, wanted: Wanted, devices: bool) -> Search {
        let (hosts, is_host) = {
            let changing = self.inner.changing.lock().unwrap();
            let hosts: Vec<_> = changing.book.other_hosts().collect();
            (hosts, changing.is_host())
        };
        // A device can't use what another one offers.
        let includes_devices = devices && is_host;
        let mut search = Search {
            node: self.clone(),
            wanted: Arc::new(wanted),
            includes_devices,
            devices_are_left: includes_devices,
            asking: FuturesUnordered::new(),
        };
        search.ask(hosts);
        search
    }
}

impl Search {
    // spec: MSVC#nodes-that-could-not-be-asked
    pub fn includes_devices(&self) -> bool {
        self.includes_devices
    }

    /// What comes of the next node to answer, or to turn out not to be one that
    /// can be asked, and nothing once that is known of them all.
    pub async fn next(&mut self) -> Option<Searched> {
        if let Some(searched) = self.asking.next().await {
            return Some(searched);
        }
        if std::mem::take(&mut self.devices_are_left) {
            self.ask_devices();
        }
        self.asking.next().await
    }

    /// Ask nodes, all at the same time.
    fn ask(&mut self, nodes: impl IntoIterator<Item = NodeId>) {
        let until = Instant::now() + SEARCH_LIMIT;
        for node in nodes {
            let (inner, wanted) = (self.node.inner.clone(), self.wanted.clone());
            let asked = async move {
                let asking = inner.offered_by(node, &wanted, WhileSought::GiveUp);
                match timeout_at(until, asking).await {
                    Ok(Some(offered)) => Searched::Offers(node, offered),
                    Ok(None) | Err(_) => Searched::NotAsked(node),
                }
            };
            self.asking.push(asked.boxed());
        }
    }

    fn ask_devices(&mut self) {
        let (dormant, others): (Vec<_>, Vec<_>) = {
            let changing = self.node.inner.changing.lock().unwrap();
            let book = &changing.book;
            let devices = book.others().filter(|(_, node_type)| !node_type.host);
            devices
                .map(|(node, _)| node)
                .partition(|node| book.is_dormant(*node))
        };
        // spec: MSVC#nodes-that-could-not-be-asked
        for node in dormant {
            self.asking.push(ready(Searched::NotAsked(node)).boxed());
        }
        self.ask(others);
    }
}
