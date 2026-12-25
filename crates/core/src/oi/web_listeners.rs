//! What each connected web interface has reported of itself.

use std::{
    collections::{BTreeSet, HashMap},
    net::SocketAddr,
};

use jiff::Timestamp;
use parking_lot::Mutex;

/// The identity of one Operator Interface connection, as the transport gives it.
pub type ConnectionId = usize;

/// A web interface, as it reports itself.
// spec: STS#web-interface-listeners
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebInterface {
    /// The socket addresses its HTTP listener binds.
    pub addresses: Vec<SocketAddr>,
    pub version: String,
    pub started_at: Timestamp,
}

/// Each web interface's report, held for as long as the connection that made
/// it stays open.
#[derive(Debug, Default)]
pub struct WebListeners {
    by_connection: Mutex<HashMap<ConnectionId, WebInterface>>,
}

impl WebListeners {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hold `interface` as what `connection` reports, in place of any it
    /// reported before.
    // spec: STS#web-interface-listeners
    pub fn report(&self, connection: ConnectionId, interface: WebInterface) {
        self.by_connection.lock().insert(connection, interface);
    }

    /// Drop what `connection` reported, as when it closes.
    // spec: STS#web-interface-listeners
    pub fn close(&self, connection: ConnectionId) {
        self.by_connection.lock().remove(&connection);
    }

    /// The addresses currently reported over every open connection.
    // spec: HOST#console-address
    pub fn addresses(&self) -> BTreeSet<SocketAddr> {
        self.by_connection
            .lock()
            .values()
            .flat_map(|interface| &interface.addresses)
            .copied()
            .collect()
    }

    /// Every web interface currently connected, the longest running first.
    ///
    /// One opens a connection for each stream it relays, and reports itself
    /// alike over them all.
    // spec: STS#infrastructure-status
    pub fn interfaces(&self) -> Vec<WebInterface> {
        let mut interfaces: Vec<WebInterface> = Vec::new();
        for interface in self.by_connection.lock().values() {
            if !interfaces.contains(interface) {
                interfaces.push(interface.clone());
            }
        }
        interfaces.sort_by_key(|interface| interface.started_at);
        interfaces
    }
}

#[cfg(test)]
impl WebInterface {
    pub(crate) fn listening_on(addresses: Vec<SocketAddr>) -> Self {
        Self {
            addresses,
            version: "0.26.0".to_owned(),
            started_at: Timestamp::UNIX_EPOCH,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn a_report_replaces_the_connections_earlier_one() {
        let listeners = WebListeners::new();
        listeners.report(1, WebInterface::listening_on(vec![addr("127.0.0.1:7894")]));
        listeners.report(
            1,
            WebInterface::listening_on(vec![addr("[::1]:7894"), addr("127.0.0.1:8000")]),
        );
        assert_eq!(
            listeners.addresses(),
            BTreeSet::from([addr("[::1]:7894"), addr("127.0.0.1:8000")])
        );
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn closing_a_connection_drops_only_its_addresses() {
        let listeners = WebListeners::new();
        listeners.report(1, WebInterface::listening_on(vec![addr("127.0.0.1:7894")]));
        listeners.report(
            2,
            WebInterface::listening_on(vec![addr("127.0.0.1:7894"), addr("127.0.0.1:9000")]),
        );
        listeners.close(2);
        assert_eq!(
            listeners.addresses(),
            BTreeSet::from([addr("127.0.0.1:7894")])
        );
        listeners.close(1);
        assert!(listeners.addresses().is_empty());
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn an_empty_report_holds_nothing() {
        let listeners = WebListeners::new();
        listeners.report(1, WebInterface::listening_on(vec![addr("127.0.0.1:7894")]));
        listeners.report(1, WebInterface::listening_on(Vec::new()));
        assert!(listeners.addresses().is_empty());
    }
}
