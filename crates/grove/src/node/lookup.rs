//! Turning DNS names into addresses to try.

use std::{future::Future, net::SocketAddr, pin::Pin, time::Duration};

use tokio::time::timeout;
use tracing::debug;

use crate::address::{NamedPort, can_be_announced};

const LOOKUP_LIMIT: Duration = Duration::from_secs(10);

/// What a [`Resolver`] is to find in its own time.
pub type Looking = Pin<Box<dyn Future<Output = Vec<SocketAddr>> + Send>>;

/// Looks up DNS names, afresh each time.
// spec: MCON#finding-peers
pub trait Resolver: Send + Sync + 'static {
    /// Every address a name leads to now, or none where it can't be looked up.
    fn look_up(&self, name: &NamedPort) -> Looking;
}

/// Looks names up as every other program on the machine does.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn look_up(&self, name: &NamedPort) -> Looking {
        let name = name.clone();
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.name.as_str(), name.port));
            match timeout(LOOKUP_LIMIT, found).await {
                Ok(Ok(found)) => found.collect(),
                Ok(Err(error)) => {
                    debug!(%name, "could not look up a name: {error}");
                    Vec::new()
                }
                Err(_) => Vec::new(),
            }
        })
    }
}

/// Look a name up, for the addresses that another node could be reached at.
// spec: MCON#finding-peers
pub(super) async fn look_up(resolver: &dyn Resolver, name: &NamedPort) -> Vec<SocketAddr> {
    let mut found = resolver.look_up(name).await;
    found.retain(|address| can_be_announced(address.ip()));
    found
}
