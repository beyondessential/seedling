//! UDP over the device, with each pair of an address and port at either end
//! being one connection.

use std::{
    collections::HashMap,
    net::SocketAddrV6,
    sync::{Arc, atomic::Ordering},
};

use bytes::Bytes;
use grove::service::{MAX_PACKET, Protocol};
use tokio::sync::mpsc;
use tracing::debug;

use super::{
    Arrived, Shared,
    packet::{Ends, udp},
};

/// How many packets of a connection wait to be taken, and how many connections
/// there may be. A flood of either loses packets, as it would anywhere.
const WAITING: usize = 64;
const MAX_FLOWS: usize = 65_536;

/// A UDP connection with something on the other side of the device, which is
/// forgotten when this is dropped.
pub struct Flow {
    shared: Arc<Shared>,
    ends: Ends,
    packets: mpsc::Receiver<Bytes>,
}

impl Flow {
    pub(super) fn new(
        shared: Arc<Shared>,
        flows: &mut HashMap<Ends, mpsc::Sender<Bytes>>,
        ends: Ends,
    ) -> Self {
        let (sender, packets) = mpsc::channel(WAITING);
        flows.insert(ends, sender);
        Self {
            shared,
            ends,
            packets,
        }
    }

    pub fn from(&self) -> SocketAddrV6 {
        self.ends.there
    }

    /// Where its packets are addressed to.
    pub fn to(&self) -> SocketAddrV6 {
        self.ends.here
    }

    pub async fn receive(&mut self) -> Bytes {
        match self.packets.recv().await {
            Some(packet) => packet,
            // It is among those there are for as long as this is.
            None => std::future::pending().await,
        }
    }

    pub fn send(&self, payload: &[u8]) {
        if payload.len() > MAX_PACKET {
            return;
        }
        let Some(device) = self.shared.device.read().unwrap().clone() else {
            return;
        };
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        for packet in udp(self.ends, payload, id) {
            if let Err(error) = rustix::io::write(device.get_ref(), &packet) {
                debug!("could not send a packet to a container: {error}");
            }
        }
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        self.shared.flows.lock().unwrap().remove(&self.ends);
    }
}

/// Pass on a packet, or take it to begin a connection where it is for a link.
pub(super) fn take(shared: &Arc<Shared>, ends: Ends, payload: Bytes) {
    let mut flows = shared.flows.lock().unwrap();
    if let Some(flow) = flows.get(&ends) {
        let _ = flow.try_send(payload);
        return;
    }
    if !shared.leads(ends.here, Protocol::Udp) || flows.len() >= MAX_FLOWS {
        return;
    }
    let Ok(place) = shared.arrived.try_reserve() else {
        return;
    };
    let flow = Flow::new(shared.clone(), &mut flows, ends);
    if let Some(first) = flows.get(&ends) {
        let _ = first.try_send(payload);
    }
    place.send(Arrived::Udp(flow));
}
