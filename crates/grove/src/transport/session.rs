use std::{any::Any, sync::LazyLock};

use noq::{
    ConnectError, ConnectionId, Side,
    crypto::{
        self, ExportKeyingMaterialError, HeaderKey, KeyPair, Keys, PacketKey, Session,
        UnsupportedVersion,
        rustls::{QuicClientConfig, QuicServerConfig},
    },
};
use noq_proto::{TransportError, transport_parameters::TransportParameters};
use rustls::{CipherSuite, crypto::aws_lc_rs, quic::Version};

use super::QUIC_VERSION;
use crate::secret::StealthSecret;

/// The one cipher suite that protects the first packets of a connection.
pub(super) fn suite() -> &'static rustls::quic::Suite {
    static SUITE: LazyLock<rustls::quic::Suite> = LazyLock::new(|| {
        aws_lc_rs::default_provider()
            .cipher_suites
            .iter()
            .filter(|suite| suite.suite() == CipherSuite::TLS13_AES_128_GCM_SHA256)
            .find_map(|suite| suite.tls13()?.quic_suite())
            .expect("the provider has AES-128-GCM with SHA-256")
    });
    &SUITE
}

// spec: MWIR#first-packets
// spec: MCON#hiding
pub(super) fn initial_keys(secret: &StealthSecret, chosen: ConnectionId, side: Side) -> Keys {
    let mixed = secret.initial_connection_id(&chosen);
    let keys = suite().keys(&mixed, side.into(), Version::V1);
    Keys {
        header: KeyPair {
            local: Box::new(keys.local.header),
            remote: Box::new(keys.remote.header),
        },
        packet: KeyPair {
            local: Box::new(keys.local.packet),
            remote: Box::new(keys.remote.packet),
        },
    }
}

/// A TLS session whose first packets are under a stealth secret.
struct Hidden {
    tls: Box<dyn Session>,
    secret: StealthSecret,
}

impl Session for Hidden {
    fn initial_keys(&self, chosen: ConnectionId, side: Side) -> Keys {
        initial_keys(&self.secret, chosen, side)
    }

    /// No node sends a retry packet, so none is a real one.
    // spec: MWIR#unsent-packets
    fn is_valid_retry(&self, _: ConnectionId, _: &[u8], _: &[u8]) -> bool {
        false
    }

    fn handshake_data(&self) -> Option<Box<dyn Any>> {
        self.tls.handshake_data()
    }

    fn peer_identity(&self) -> Option<Box<dyn Any>> {
        self.tls.peer_identity()
    }

    fn early_crypto(&self) -> Option<(Box<dyn HeaderKey>, Box<dyn PacketKey>)> {
        self.tls.early_crypto()
    }

    fn early_data_accepted(&self) -> Option<bool> {
        self.tls.early_data_accepted()
    }

    fn is_handshaking(&self) -> bool {
        self.tls.is_handshaking()
    }

    fn read_handshake(&mut self, bytes: &[u8]) -> Result<bool, TransportError> {
        self.tls.read_handshake(bytes)
    }

    fn transport_parameters(&self) -> Result<Option<TransportParameters>, TransportError> {
        self.tls.transport_parameters()
    }

    fn write_handshake(&mut self, bytes: &mut Vec<u8>) -> Option<Keys> {
        self.tls.write_handshake(bytes)
    }

    fn next_1rtt_keys(&mut self) -> Option<KeyPair<Box<dyn PacketKey>>> {
        self.tls.next_1rtt_keys()
    }

    fn export_keying_material(
        &self,
        output: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<(), ExportKeyingMaterialError> {
        self.tls.export_keying_material(output, label, context)
    }
}

/// How the opener of a connection starts its session.
pub(super) struct Opening {
    tls: QuicClientConfig,
    secret: StealthSecret,
}

impl Opening {
    pub(super) fn new(tls: QuicClientConfig, secret: StealthSecret) -> Self {
        Self { tls, secret }
    }
}

impl crypto::ClientConfig for Opening {
    fn start_session(
        &self,
        version: u32,
        name: &str,
        parameters: &TransportParameters,
    ) -> Result<Box<dyn Session>, ConnectError> {
        Ok(Box::new(Hidden {
            tls: self.tls.start_session(version, name, parameters)?,
            secret: self.secret.clone(),
        }))
    }
}

/// How the acceptor of a connection starts its session.
pub(super) struct Answering {
    tls: QuicServerConfig,
    secret: StealthSecret,
}

impl Answering {
    pub(super) fn new(tls: QuicServerConfig, secret: StealthSecret) -> Self {
        Self { tls, secret }
    }
}

impl crypto::ServerConfig for Answering {
    fn initial_keys(&self, version: u32, chosen: ConnectionId) -> Result<Keys, UnsupportedVersion> {
        if version != QUIC_VERSION {
            return Err(UnsupportedVersion);
        }
        Ok(initial_keys(&self.secret, chosen, Side::Server))
    }

    // spec: MWIR#unsent-packets
    fn retry_tag(&self, _: u32, _: ConnectionId, _: &[u8]) -> [u8; 16] {
        unreachable!("nothing asks for a retry packet")
    }

    fn start_session(&self, version: u32, parameters: &TransportParameters) -> Box<dyn Session> {
        Box::new(Hidden {
            tls: self.tls.start_session(version, parameters),
            secret: self.secret.clone(),
        })
    }
}
