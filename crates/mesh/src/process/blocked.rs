//! Finding the peers whose mesh port a firewall may be blocking.

use std::{collections::BTreeMap, net::SocketAddr, sync::Arc, time::Duration};

use grove::id::NodeId;
use tracing::warn;

use super::{Process, State};
use crate::probe;

/// How often to look.
const EVERY: Duration = Duration::from_secs(60);

/// How long a port has not to have answered for.
// spec: MCON#blocked-port
const UNANSWERED_FOR: Duration = Duration::from_secs(15 * 60);

impl Process {
    /// Keep an eye out for peers whose hosts answer while their mesh ports do
    /// not.
    pub(super) async fn watch_for_blocks(self: &Arc<Self>) {
        loop {
            tokio::time::sleep(EVERY).await;
            let found = match self.state() {
                State::Running(live) => {
                    let mut silent: BTreeMap<NodeId, Vec<SocketAddr>> = BTreeMap::new();
                    for unanswered in live.node.unanswered() {
                        if unanswered.lasting >= UNANSWERED_FOR {
                            silent
                                .entry(unanswered.node)
                                .or_default()
                                .push(unanswered.address);
                        }
                    }
                    blocked(silent).await
                }
                State::Waiting | State::Unreadable(_) => BTreeMap::new(),
            };
            self.blocked.send_if_modified(|blocked| {
                for (node, address) in &found {
                    if !blocked.contains_key(node) {
                        warn!(%node, %address, "a peer's host answers, and its mesh port does not");
                    }
                }
                let changed = *blocked != found;
                *blocked = found;
                changed
            });
            // The time that a shared identity was last seen passes as well.
            self.stir();
        }
    }
}

/// Those of the peers that have a host answering at some address.
async fn blocked(silent: BTreeMap<NodeId, Vec<SocketAddr>>) -> BTreeMap<NodeId, SocketAddr> {
    let mut probing = tokio::task::JoinSet::new();
    for (node, addresses) in silent {
        probing.spawn(async move {
            for address in addresses {
                if probe::answers(address).await {
                    return Some((node, address));
                }
            }
            None
        });
    }
    probing.join_all().await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MCON#blocked-port
    #[tokio::test]
    async fn a_peer_is_blocked_where_its_host_answers_at_any_address() {
        let node = NodeId::from_bytes([7; NodeId::LEN]);
        let there: SocketAddr = "127.0.0.1:1".parse().unwrap();
        // The discard prefix, where nothing can be.
        let nowhere: SocketAddr = "[100::1]:1".parse().unwrap();
        let silent = BTreeMap::from([(node, vec![nowhere, there])]);
        assert_eq!(blocked(silent).await, BTreeMap::from([(node, there)]));
        assert!(blocked(BTreeMap::new()).await.is_empty());
    }
}
