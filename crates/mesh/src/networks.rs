//! Keeping up with the addresses that the host has.

use std::time::{Duration, Instant};

use ipnet::IpNet;
use seedling_core::runtime::retry::RetryGate;
use seedling_linux::mesh_networks::{Changes, HeldAddress, read};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tracing::{error, warn};

/// The addresses the host has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The networks that are the runtime's, whose interfaces were left out.
    pub besides: Vec<IpNet>,
    pub addresses: Vec<HeldAddress>,
}

/// How long to let changes settle, since a network that comes up makes several.
const SETTLE: Duration = Duration::from_millis(500);

/// How often to look all the same, in case a change went by unheard.
const ANYWAY: Duration = Duration::from_secs(10 * 60);

const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

/// Follow the addresses on the host's interfaces, but for those that `own` has
/// as the runtime's. Nothing is taken to have changed while they can't be read.
// spec: MPRC#network-changes
pub async fn follow(mut own: watch::Receiver<Vec<IpNet>>, held: watch::Sender<Option<Held>>) {
    let mut gate = RetryGate::new(AGAIN.0, AGAIN.1);
    loop {
        let problem = match Changes::follow() {
            Ok(changes) => follow_with(changes, &mut own, &held, &mut gate).await,
            Err(problem) => problem,
        };
        error!("lost track of the host's networks, and will try again: {problem}");
        gate.record_failure(Instant::now());
        sleep(gate.delay()).await;
    }
}

async fn follow_with(
    mut changes: Changes,
    own: &mut watch::Receiver<Vec<IpNet>>,
    held: &watch::Sender<Option<Held>>,
    gate: &mut RetryGate,
) -> String {
    loop {
        let besides = own.borrow_and_update().clone();
        let found = match read(&besides).await {
            Ok(addresses) => Some(Held { besides, addresses }),
            Err(problem) => return problem,
        };
        gate.record_success();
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
            told = own.changed() => {
                if told.is_err() {
                    warn!("nothing follows the host's networks any longer");
                    std::future::pending::<()>().await;
                }
            }
            () = sleep(ANYWAY) => {}
        }
    }
}
