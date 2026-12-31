//! Turning DNS names into addresses to try, and telling which way each leads.

use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    time::Duration,
};

use tokio::time::timeout;
use tracing::{debug, warn};

use super::Inner;
use crate::address::{MAX_LED_TO, NamedPort, announceable};

const LOOKUP_LIMIT: Duration = Duration::from_secs(10);

/// How many times over to ask the machine at once which way it sends. Each asks
/// over a socket of its own, and it is for a peer to say how many addresses it
/// is at.
pub(super) const ROUTES_ASKED: usize = 32;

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

/// What a [`Routes`] is to find in its own time.
pub type Routing = Pin<Box<dyn Future<Output = Result<Option<u32>, String>> + Send>>;

/// Tells which way the machine sends.
// spec: MCON#finding-peers
pub trait Routes: Send + Sync + 'static {
    /// The index of the interface that the machine would send to an address by
    /// now, or nothing where it has no route there.
    fn sends_by(&self, ip: IpAddr) -> Routing;
}

/// For a machine whose routes make no difference, as it excludes no interface.
///
/// A node that excludes any has to be given the machine's real routes. With
/// this it would keep the addresses of those interfaces to itself, but still
/// connect to others by them.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnyRoute;

impl Routes for AnyRoute {
    fn sends_by(&self, _ip: IpAddr) -> Routing {
        Box::pin(async { Ok(None) })
    }
}

/// By which interface this machine would send to an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LeadsBy {
    /// One that the node may use, or none.
    Clear,
    /// This one, which the node does not use by itself.
    Excluded(u32),
    /// That can't be told.
    Untold,
}

impl Inner {
    /// Look a name up, for the addresses that another node could be reached at.
    /// Whoever answers for the name says how many there are, so only the first
    /// few are taken.
    // spec: MCON#finding-peers
    // spec: MWIR#announcements
    pub(super) async fn look_up(&self, name: &NamedPort) -> Vec<SocketAddr> {
        let mut found = announceable(self.resolver.look_up(name).await);
        let excluded = self.excluded.borrow().clone();
        found.retain(|address| !excluded.holds(*address));
        found.truncate(MAX_LED_TO);
        found
    }

    /// Whether an address leads by an interface that the node does not use by
    /// itself.
    // spec: MCON#finding-peers
    pub(super) async fn leads_by(&self, address: SocketAddr) -> LeadsBy {
        if self.excluded.borrow().interfaces.is_empty() {
            return LeadsBy::Clear;
        }
        let interface = match address {
            // A link-local address says which way it leads.
            SocketAddr::V6(address) if address.scope_id() != 0 => Ok(Some(address.scope_id())),
            _ => {
                let _asking = self.asking_routes.acquire().await;
                self.routes.sends_by(address.ip().to_canonical()).await
            }
        };
        match interface {
            Ok(Some(by)) if self.excluded.borrow().interfaces.contains(&by) => {
                LeadsBy::Excluded(by)
            }
            Ok(_) => LeadsBy::Clear,
            Err(error) => {
                warn!(%address, "cannot tell which interface leads to a node: {error}");
                LeadsBy::Untold
            }
        }
    }
}
