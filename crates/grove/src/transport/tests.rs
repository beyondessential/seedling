use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use rustls::{
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use tokio::time::timeout;

use super::*;
use crate::testing::{Datagram, Fate, Network};

/// Takes any certificate: these tests are about what is outside TLS.
#[derive(Debug)]
struct Anyone;

impl ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

impl ClientCertVerifier for Anyone {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

fn certificate() -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
    let certificate = rcgen::CertificateParams::default()
        .self_signed(&pair)
        .unwrap();
    (
        vec![certificate.der().clone()],
        PrivateKeyDer::Pkcs8(pair.serialize_der().into()),
    )
}

const ALPN: &[u8] = b"bes.grove/1";

fn server_tls() -> rustls::ServerConfig {
    let (chain, key) = certificate();
    let mut tls =
        rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_client_cert_verifier(Arc::new(Anyone))
            .with_single_cert(chain, key)
            .unwrap();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls
}

fn client_tls() -> rustls::ClientConfig {
    let (chain, key) = certificate();
    let mut tls =
        rustls::ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Anyone))
            .with_client_auth_cert(chain, key)
            .unwrap();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls
}

const ACCEPTOR: &str = "10.0.0.1:6374";
const OPENER: &str = "10.0.0.2:6374";
const ALLOWANCE: Allowance = Allowance {
    streams: VarInt::from_u32(100),
    stream_waiting: VarInt::from_u32(1 << 20),
    waiting: VarInt::from_u32(1 << 24),
};
const STRANGER: &str = "10.0.0.9:9";

fn address(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn port(network: &Network, at: &str) -> Arc<Endpoint> {
    Arc::new(Endpoint::new(network.socket(address(at)), None).unwrap())
}

fn on(port: &Arc<Endpoint>) -> Transport {
    Transport::new(port.clone(), vec![], true, ALLOWANCE, 1024).unwrap()
}

/// The transport of the only node on a port.
fn alone_at(network: &Network, at: &str) -> Transport {
    on(&port(network, at))
}

fn accept(transport: &Transport, secrets: &[&StealthSecret]) {
    transport.accept_secrets(vec![], secrets.iter().copied().cloned().collect());
}

/// A node that takes every connection and says what it was opened under.
fn acceptor(network: &Network, secrets: &[&StealthSecret]) -> Arc<Transport> {
    acceptor_on(&port(network, ACCEPTOR), secrets)
}

fn acceptor_on(port: &Arc<Endpoint>, secrets: &[&StealthSecret]) -> Arc<Transport> {
    let transport = Arc::new(on(port));
    accept(&transport, secrets);
    let taking = transport.clone();
    tokio::spawn(async move {
        while let Some(arrival) = taking.next().await {
            let secret = arrival.secret().clone();
            tokio::spawn(async move {
                let connection = arrival.accept(server_tls()).unwrap().await?;
                let mut stream = connection.open_uni().await?;
                stream
                    .write_all(secret.id().as_bytes())
                    .await
                    .expect("just opened");
                stream.finish().expect("just opened");
                connection.closed().await;
                Ok::<_, ConnectionError>(())
            });
        }
    });
    transport
}

fn opener(network: &Network) -> Transport {
    alone_at(network, OPENER)
}

/// Open a connection and learn which secret the acceptor took it to be under.
async fn open(transport: &Transport, secret: &StealthSecret) -> Option<noq::Connection> {
    let connecting = transport
        .connect(address(ACCEPTOR), secret.clone(), None, client_tls())
        .unwrap();
    let connection = timeout(Duration::from_secs(20), connecting)
        .await
        .ok()?
        .ok()?;
    let mut stream = connection.accept_uni().await.ok()?;
    let mut id = [0; 16];
    stream.read_exact(&mut id).await.ok()?;
    assert_eq!(&id, secret.id().as_bytes());
    Some(connection)
}

async fn settle() {
    tokio::time::sleep(Duration::from_secs(120)).await;
}

// spec: MWIR#first-packets
// spec: MCON#stealth-secrets
#[tokio::test(start_paused = true)]
async fn one_endpoint_serves_every_secret_it_accepts_at_once() {
    let network = Network::new();
    let (first, second) = (StealthSecret::generate(), StealthSecret::generate());
    let acceptor = acceptor(&network, &[&first, &second]);
    let opener = opener(&network);

    let under_first = open(&opener, &first).await.expect("connected");
    let under_second = open(&opener, &second).await.expect("connected");
    assert!(open(&opener, &StealthSecret::generate()).await.is_none());

    accept(&acceptor, &[&second]);
    assert!(open(&opener, &first).await.is_none());
    assert!(open(&opener, &second).await.is_some());

    // spec: MWIR#first-packets
    settle().await;
    assert!(under_first.close_reason().is_none());
    assert!(under_second.close_reason().is_none());
}

/// The packets of one whole connection, from first to last.
async fn recording(network: &Network, secret: &StealthSecret) -> Vec<Datagram> {
    network.forget();
    let opener = opener(network);
    let connection = open(&opener, secret).await.expect("connected");
    connection.close(Closing::Refused.code(), b"");
    settle().await;
    network.recorded()
}

fn from_stranger(bytes: Vec<u8>) -> Datagram {
    Datagram {
        from: address(STRANGER),
        to: address(ACCEPTOR),
        bytes,
    }
}

/// An initial packet that ordinary QUIC takes, so protected under keys anyone
/// can work out.
fn ordinary_first_packet(version: u32, chosen: &[u8], len: usize) -> Vec<u8> {
    let payload_len = 1100;
    let mut packet = vec![0xc0];
    packet.extend(version.to_be_bytes());
    packet.push(chosen.len() as u8);
    packet.extend(chosen);
    packet.push(8);
    packet.extend([7; 8]);
    packet.push(0);
    packet.extend((0x4000 | (1 + payload_len + 16) as u16).to_be_bytes());
    let header_len = packet.len() + 1;
    packet.push(0);
    // A PING, and then padding.
    packet.push(1);
    packet.resize(header_len + payload_len + 16, 0);

    let keys = session::suite()
        .keys(chosen, rustls::Side::Client, rustls::quic::Version::V1)
        .local;
    let (header, payload) = packet.split_at_mut(header_len);
    let tag = keys
        .packet
        .encrypt_in_place(0, header, &mut payload[..payload_len])
        .unwrap();
    payload[payload_len..].copy_from_slice(tag.as_ref());
    let (header, payload) = packet.split_at_mut(header_len - 1);
    let (number, rest) = payload.split_at_mut(4);
    keys.header
        .encrypt_in_place(&rest[..16], &mut header[0], number)
        .unwrap();
    packet.resize(len, 0);
    packet
}

// spec: MCON#hiding
// spec: MWIR#packets
// spec: MWIR#unsent-packets
#[tokio::test(start_paused = true)]
async fn a_stranger_gets_no_answer() {
    let network = Network::new();
    let secret = StealthSecret::generate();
    let _acceptor = acceptor(&network, &[&secret]);
    let recording = recording(&network, &secret).await;
    let first = &recording[0];
    let mut established = recording
        .iter()
        .filter(|datagram| datagram.to == address(ACCEPTOR) && datagram.bytes[0] & 0x80 == 0)
        .map(|datagram| datagram.bytes.clone());

    let mut attempts = vec![
        ("ordinary QUIC", ordinary_first_packet(1, &[9; 20], 1200)),
        (
            "an unknown version",
            ordinary_first_packet(0x5a5a_5a5a, &[9; 20], 1200),
        ),
        (
            "a short connection ID",
            ordinary_first_packet(1, &[9; 7], 1200),
        ),
        (
            "the mark of the secret on ordinary QUIC",
            ordinary_first_packet(1, &secret.connection_id_for(None), 1200),
        ),
        (
            "a connection ID cut short",
            ordinary_first_packet(1, &secret.connection_id_for(None)[..19], 1200),
        ),
        ("no connection ID", ordinary_first_packet(1, &[], 1200)),
        ("nothing", vec![]),
        ("one byte", vec![0x40]),
        ("a beacon", vec![0x3f; 1200]),
        (
            "a packet of a connection that has ended",
            established.next().expect("sent some"),
        ),
        ("a first packet cut short", first.bytes[..1199].to_vec()),
    ];
    for byte in 0..=255u8 {
        let mut random = vec![0; 1300];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut random);
        random[0] = byte;
        attempts.push(("random bytes", random));
    }

    for (what, bytes) in attempts {
        network.forget();
        network.send(from_stranger(bytes));
        settle().await;
        assert_eq!(network.sent_by(address(ACCEPTOR)), [], "{what}");
    }

    // The same packet unaltered is a real one, and shows the test would notice.
    network.send(from_stranger(first.bytes.clone()));
    settle().await;
    assert_ne!(network.sent_by(address(ACCEPTOR)), []);
}

// spec: MCON#hiding
// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn an_altered_first_packet_gets_no_answer() {
    let network = Network::new();
    let secret = StealthSecret::generate();
    let _acceptor = acceptor(&network, &[&secret]);
    let first = recording(&network, &secret).await.remove(0).bytes;
    network.forget();

    let protected = initial::Packet::decode(&first).expect("opens a connection");
    // What follows the packet in its datagram isn't part of it.
    let len = protected.len();
    for bit in 0..len * 8 {
        let mut altered = first.clone();
        altered[bit / 8] ^= 1 << (bit % 8);
        network.send(from_stranger(altered));
    }
    settle().await;
    assert_eq!(network.sent_by(address(ACCEPTOR)), []);
}

// spec: MCON#hiding
#[tokio::test(start_paused = true)]
async fn recordings_have_nothing_in_common() {
    let network = Network::new();
    let secret = StealthSecret::generate();
    let _acceptor = acceptor(&network, &[&secret]);
    let one = recording(&network, &secret).await;
    let other = recording(&network, &secret).await;

    // Eight bytes in a row are more than the fixed parts of a QUIC header.
    let runs = |recording: &[Datagram]| -> std::collections::HashSet<Vec<u8>> {
        recording
            .iter()
            .flat_map(|datagram| datagram.bytes.windows(8).map(<[u8]>::to_vec))
            .filter(|run| run.iter().any(|byte| *byte != 0))
            .collect()
    };
    let shared: Vec<_> = runs(&one).intersection(&runs(&other)).cloned().collect();
    assert_eq!(shared, Vec::<Vec<u8>>::new());
}

// spec: MCON#hiding
#[tokio::test(start_paused = true)]
async fn the_first_packets_are_unreadable_without_the_secret() {
    let network = Network::new();
    let secret = StealthSecret::generate();
    let _acceptor = acceptor(&network, &[&secret]);
    let recording = recording(&network, &secret).await;

    let packet = initial::Packet::decode(&recording[0].bytes).unwrap();
    assert!(packet.authenticates_under(&secret));
    assert!(!packet.authenticates_under(&StealthSecret::generate()));
    let chosen = packet.connection_id.to_vec();
    assert!(!packet.authenticates_with(&chosen), "as ordinary QUIC");

    // The packets that would say it are the ones ordinary QUIC leaves open.
    for datagram in &recording {
        assert!(
            !datagram
                .bytes
                .windows(ALPN.len())
                .any(|window| window == ALPN)
        );
    }
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn only_a_packet_with_the_mark_of_a_secret_is_decrypted() {
    let network = Network::new();
    let secret = StealthSecret::generate();
    let others: Vec<_> = (0..300).map(|_| StealthSecret::generate()).collect();
    let accepted: Vec<_> = others.iter().chain([&secret]).collect();
    let acceptor = acceptor(&network, &accepted);
    let decrypted = || acceptor.endpoint.door.decrypted.swap(0, Ordering::Relaxed);

    let first = recording(&network, &secret).await.remove(0).bytes;
    decrypted();
    network.send(from_stranger(first.clone()));
    settle().await;
    assert_eq!(decrypted(), 1);

    // Someone who has recorded an opening can put its connection ID on anything.
    let recorded: [u8; OPENING_ID] = first[6..][..OPENING_ID].try_into().unwrap();
    network.send(from_stranger(ordinary_first_packet(1, &recorded, 1200)));
    settle().await;
    assert_eq!(decrypted(), 1);

    let mut altered = recorded;
    altered[0] ^= 1;
    for id in [altered, [9; OPENING_ID]] {
        network.send(from_stranger(ordinary_first_packet(1, &id, 1200)));
    }
    settle().await;
    assert_eq!(decrypted(), 0);
}

/// Two nodes on one port, each taking every connection under a secret of its own.
fn neighbours(network: &Network) -> [(Arc<Transport>, StealthSecret); 2] {
    let port = port(network, ACCEPTOR);
    [(), ()].map(|()| {
        let secret = StealthSecret::generate();
        (acceptor_on(&port, &[&secret]), secret)
    })
}

/// What an opener sends before anyone answers it.
async fn opening(network: &Network, secret: &StealthSecret) -> Vec<Datagram> {
    network.forget();
    let opener = opener(network);
    let connecting = opener.connect(
        "10.0.0.7:7".parse().unwrap(),
        secret.clone(),
        None,
        client_tls(),
    );
    let _ = timeout(Duration::from_millis(10), connecting.unwrap()).await;
    network.sent_by(address(OPENER))
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn what_follows_a_first_packet_fits_in_what_is_held_of_it() {
    let sent = opening(&Network::new(), &StealthSecret::generate()).await;
    let len: usize = sent.iter().map(|datagram| datagram.bytes.len()).sum();
    assert_eq!(sent.len(), 2);
    assert!(len as u64 <= MAX_FOLLOWING / 4, "{len}");
}

/// A path that ends at `node`, and whoever is at the first relay of it.
async fn path_to(
    network: &Network,
    node: &Arc<Transport>,
    seat: u8,
) -> (SocketAddr, noq::Connection) {
    let relay = alone_at(network, &format!("10.0.1.{seat}:1"));
    let secret = StealthSecret::generate();
    accept(&relay, &[&secret]);
    let hop = node.connect(
        relay.local_addr().unwrap(),
        secret.clone(),
        None,
        client_tls(),
    );
    let (hop, relay_end) = tokio::join!(hop.unwrap().into_future(), async {
        let arrival = relay.next().await.unwrap();
        arrival.accept(server_tls()).unwrap().await.unwrap()
    });
    let hop = Hop {
        quic: hop.unwrap(),
        number: 4,
    };
    // The relay has nothing more to do, and closes once it is dropped.
    std::mem::forget(relay);
    (node.relayed().open(hop), relay_end)
}

/// Whether anything is sent over a path within a while.
async fn is_sent_over(relay_end: &noq::Connection) -> bool {
    let sent = timeout(Duration::from_secs(5), relay_end.read_datagram()).await;
    sent.is_ok_and(|sent| sent.is_ok())
}

// spec: MWIR#first-packets
// spec: MWIR#relayed-packets
#[tokio::test(start_paused = true)]
async fn a_packet_for_one_node_gets_no_answer_over_the_path_of_another() {
    let network = Network::new();
    let [(one, _), (other, secret)] = neighbours(&network);
    let (path, relay_end) = path_to(&network, &one, 1).await;
    let (own_path, own_relay_end) = path_to(&network, &other, 2).await;

    let first = opening(&network, &secret).await.remove(0).bytes;
    one.relayed().arrived(path, first.clone().into());
    assert!(!is_sent_over(&relay_end).await);
    other.relayed().arrived(own_path, first.into());
    assert!(
        is_sent_over(&own_relay_end).await,
        "the node itself answers"
    );
}

// spec: MWIR#relayed-packets
#[tokio::test(start_paused = true)]
async fn a_recording_of_one_node_draws_nothing_over_the_path_of_another() {
    let network = Network::new();
    let [(one, _), (other, secret)] = neighbours(&network);
    let (path, relay_end) = path_to(&network, &one, 1).await;
    let (own_path, own_relay_end) = path_to(&network, &other, 2).await;
    let opener = opener(&network);
    let connection = open(&opener, &secret).await.expect("connected");
    settle().await;

    for (node, path, relay_end, is_own) in [
        (&one, path, relay_end, false),
        (&other, own_path, own_relay_end, true),
    ] {
        // One that has never arrived has the node answer wherever it came from.
        network.forget();
        network.rule(|datagram| match datagram.from == address(OPENER) {
            true => Fate::Drop,
            false => Fate::Deliver,
        });
        connection.send_datagram(vec![0; 100].into()).unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let recorded = network.sent_by(address(OPENER)).remove(0).bytes;
        node.relayed().arrived(path, recorded.into());
        assert_eq!(is_sent_over(&relay_end).await, is_own);
        network.rule(|_| Fate::Deliver);
        settle().await;
        assert!(connection.close_reason().is_none());
    }
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn a_flood_at_one_node_leaves_another_taking_connections() {
    let network = Network::new();
    let port = port(&network, ACCEPTOR);
    let (flooded, secret) = (StealthSecret::generate(), StealthSecret::generate());
    // It takes up nothing of what is opened with it.
    let busy = on(&port);
    accept(&busy, &[&flooded]);
    let _other = acceptor_on(&port, &[&secret]);
    network.stop_recording();
    let flooding = alone_at(&network, STRANGER);
    let tls = client_tls();
    let unanswered: Vec<_> = (0..MAX_WAITING * 2)
        .map(|_| {
            let connecting =
                flooding.connect(address(ACCEPTOR), flooded.clone(), None, tls.clone());
            connecting.unwrap()
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(busy.knocks.lock().await.len(), MAX_WAITING);
    let opener = opener(&network);
    assert!(open(&opener, &secret).await.is_some());
    drop(unanswered);
}

// spec: MWIR#beacon-answers
#[tokio::test(start_paused = true)]
async fn beacons_go_to_every_node_that_is_on_a_local_network() {
    let network = Network::new();
    let port = port(&network, ACCEPTOR);
    let nodes = [on(&port), on(&port), on(&port)];
    for hearing in &nodes[1..] {
        hearing.hear_beacons(true);
    }
    network.send(from_stranger(vec![0; crate::beacon::Beacon::LEN]));
    settle().await;
    let mut heard = Vec::new();
    for node in &nodes {
        heard.push(node.beacons.lock().await.len());
    }
    assert_eq!(heard, [0, 1, 1]);
}
