//! What comes in QUIC datagrams.

use super::{Connection, Inner, relaying, services::icmp};
use crate::{address::mesh_address, service::Datagram};

impl Inner {
    /// Act on what comes in datagrams.
    // spec: MWIR#service-datagrams
    pub(super) async fn receive_datagrams(&self, connection: &Connection) {
        while let Ok(datagram) = connection.quic().read_datagram().await {
            // spec: MWIR#untrusted-nodes
            if !connection.is_trusted() {
                continue;
            }
            match Datagram::decode(&datagram) {
                Some(Datagram::Packet(number, payload)) => {
                    connection.pass_packet(number, datagram.slice_ref(payload));
                }
                Some(Datagram::Relayed(number, packet)) => {
                    let packet = datagram.slice_ref(packet);
                    relaying::pass_on(self, connection, number, packet);
                }
                Some(Datagram::Icmp(message)) => {
                    let ends = (
                        mesh_address(connection.peer()),
                        mesh_address(connection.local()),
                    );
                    if let Some(reply) = icmp::answer(message, ends.0, ends.1) {
                        let reply = Datagram::Icmp(&reply).encode();
                        let _ = connection.quic().send_datagram(reply.into());
                    }
                }
                None => {}
            }
        }
    }
}
