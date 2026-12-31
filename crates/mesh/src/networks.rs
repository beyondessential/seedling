//! Keeping up with the addresses that the host has.

use std::{net::IpAddr, time::Duration};

use grove::{
    address::Excluded,
    node::{Routes, Routing},
};
use seedling_core::runtime::retry::Backoff;
use seedling_linux::mesh_networks::{Changes, ExcludedBy, Networks, read, sends_by};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tracing::{error, warn};

/// What the host's interfaces hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// What the excluded interfaces were told by.
    pub besides: ExcludedBy,
    pub networks: Networks,
}

impl Held {
    /// What a node is to leave alone.
    // spec: MPRC#excluded-interfaces
    pub fn excluded(&self) -> Excluded {
        let excluded = &self.networks.excluded;
        Excluded {
            interfaces: excluded.interfaces.keys().copied().collect(),
            addresses: excluded.addresses.keys().copied().collect(),
        }
    }
}

/// The routes of this host, as they stand each time they are asked.
// spec: MCON#finding-peers
pub struct HostRoutes;

impl Routes for HostRoutes {
    fn sends_by(&self, ip: IpAddr) -> Routing {
        Box::pin(sends_by(ip))
    }
}

/// How long to let changes settle, since a network that comes up makes several.
const SETTLE: Duration = Duration::from_millis(500);

/// How often to look all the same, in case a change went by unheard.
const ANYWAY: Duration = Duration::from_secs(10 * 60);

const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

/// Follow the addresses on the host's interfaces, excluding those that `excluded`
/// tells. Nothing is taken to have changed while they can't be read.
// spec: MPRC#network-changes
pub async fn follow(mut excluded: watch::Receiver<ExcludedBy>, held: watch::Sender<Option<Held>>) {
    let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
    loop {
        let problem = match Changes::follow() {
            Ok(changes) => follow_with(changes, &mut excluded, &held, &mut backoff).await,
            Err(problem) => problem,
        };
        error!("lost track of the host's networks, and will try again: {problem}");
        sleep(backoff.failed()).await;
    }
}

async fn follow_with(
    mut changes: Changes,
    excluded: &mut watch::Receiver<ExcludedBy>,
    held: &watch::Sender<Option<Held>>,
    backoff: &mut Backoff,
) -> String {
    loop {
        let besides = excluded.borrow_and_update().clone();
        let found = match read(&besides).await {
            Ok(networks) => Some(Held { besides, networks }),
            Err(problem) => return problem,
        };
        backoff.reset();
        held.send_if_modified(|held| {
            let changed = *held != found;
            *held = found;
            changed
        });
        tokio::select! {
            change = changes.next() => {
                if change.is_none() {
                    return "the kernel no longer says when they change".into();
                }
                // Whatever else comes by the time it settles is part of it.
                while let Ok(Some(())) = timeout(SETTLE, changes.next()).await {}
            }
            told = excluded.changed() => {
                if told.is_err() {
                    warn!("nothing follows the host's networks any longer");
                    std::future::pending::<()>().await;
                }
            }
            () = sleep(ANYWAY) => {}
        }
    }
}
