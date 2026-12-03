//! The HTTP listener addresses each connected web interface has reported.

use std::{
    collections::{BTreeSet, HashMap},
    net::SocketAddr,
};

use parking_lot::Mutex;

/// The identity of one Operator Interface connection, as the transport gives it.
pub type ConnectionId = usize;

/// The socket addresses the web interface's HTTP listener binds, held for as
/// long as the connection that reported them stays open.
#[derive(Debug, Default)]
pub struct WebListeners {
    by_connection: Mutex<HashMap<ConnectionId, Vec<SocketAddr>>>,
}

impl WebListeners {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hold `addresses` as what `connection` reports, in place of any it
    /// reported before.
    // spec: STS#web-interface-listeners
    pub fn report(&self, connection: ConnectionId, addresses: Vec<SocketAddr>) {
        self.by_connection.lock().insert(connection, addresses);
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
            .flatten()
            .copied()
            .collect()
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
        listeners.report(1, vec![addr("127.0.0.1:7894")]);
        listeners.report(1, vec![addr("[::1]:7894"), addr("127.0.0.1:8000")]);
        assert_eq!(
            listeners.addresses(),
            BTreeSet::from([addr("[::1]:7894"), addr("127.0.0.1:8000")])
        );
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn closing_a_connection_drops_only_its_addresses() {
        let listeners = WebListeners::new();
        listeners.report(1, vec![addr("127.0.0.1:7894")]);
        listeners.report(2, vec![addr("127.0.0.1:7894"), addr("127.0.0.1:9000")]);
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
        listeners.report(1, vec![addr("127.0.0.1:7894")]);
        listeners.report(1, Vec::new());
        assert!(listeners.addresses().is_empty());
    }
}
