use std::time::Duration;

use noq::{ConnectionId, ConnectionIdGenerator, InvalidCid};
use rand::Rng;

/// Random connection IDs that are never owned up to.
///
/// `noq` sends a stateless reset to whoever names a connection ID that this
/// says it might have made, once no connection has it.
// spec: MWIR#unsent-packets
#[derive(Debug, Default)]
pub(super) struct UnansweredConnectionIds;

impl UnansweredConnectionIds {
    const LEN: usize = 8;
}

impl ConnectionIdGenerator for UnansweredConnectionIds {
    fn generate_cid(&mut self) -> ConnectionId {
        let mut id = [0; Self::LEN];
        rand::rng().fill_bytes(&mut id);
        ConnectionId::new(&id)
    }

    fn validate(&self, _: ConnectionId) -> Result<(), InvalidCid> {
        Err(InvalidCid)
    }

    fn cid_len(&self) -> usize {
        Self::LEN
    }

    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}
