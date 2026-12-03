//! Which pod instance or shell session a connection to the metadata endpoint
//! belongs to.

use std::net::Ipv6Addr;

/// What looking a connection's source address up found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<C> {
    /// The pod instance or shell session the connection belongs to.
    Found(C),
    /// The connection belongs to neither a pod instance of a registered app
    /// nor a live shell session.
    Unknown,
    /// Which pod instance or shell session the connection belongs to could
    /// not be determined, for the reason given. Never taken for
    /// [`Lookup::Unknown`].
    Undetermined(String),
}

/// Looks up the caller behind a connection's source address.
// spec: META#callers
pub trait Callers: Send + Sync + 'static {
    /// What a lookup that finds the caller hands the endpoint's handlers.
    type Caller: Clone + Send + Sync + 'static;

    fn lookup(&self, source: Ipv6Addr) -> Lookup<Self::Caller>;
}

/// Stands in for the caller table until one is built.
pub struct NoCallerTable;

impl Callers for NoCallerTable {
    type Caller = ();

    fn lookup(&self, _source: Ipv6Addr) -> Lookup<()> {
        todo!("attribute connections to pod instances and shell sessions")
    }
}
