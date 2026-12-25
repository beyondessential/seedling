use aws_lc_rs::{
    encoding::AsDer,
    hkdf,
    signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair},
};
use noq::crypto::{
    self, Keys, Session,
    rustls::{QuicClientConfig, QuicServerConfig},
};
use noq::{ConnectionId, Endpoint, EndpointConfig, Side};
use rustls::{
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
    crypto::CryptoProvider,
    pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
        UnixTime,
    },
    sign::CertifiedKey,
};
use std::{any::Any, net::UdpSocket, sync::Arc, time::Duration};

const VER: u32 = 0x5a3c_91e7;
const V1: u32 = 1;
type Secret = [u8; 32];

// Mix the mesh secret into the connection ID that the standard derivation uses.
fn mixed(secret: &Secret, cid: ConnectionId) -> ConnectionId {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, secret);
    let prk = salt.extract(&cid);
    struct L;
    impl hkdf::KeyType for L {
        fn len(&self) -> usize {
            20
        }
    }
    let mut out = [0u8; 20];
    prk.expand(&[b"mesh initial"], L)
        .unwrap()
        .fill(&mut out)
        .unwrap();
    ConnectionId::new(&out)
}
struct S(Box<dyn Session>, Secret);
impl Session for S {
    fn initial_keys(&self, c: ConnectionId, s: Side) -> Keys {
        self.0.initial_keys(mixed(&self.1, c), s)
    }
    fn handshake_data(&self) -> Option<Box<dyn Any>> {
        self.0.handshake_data()
    }
    fn peer_identity(&self) -> Option<Box<dyn Any>> {
        self.0.peer_identity()
    }
    fn early_crypto(&self) -> Option<(Box<dyn crypto::HeaderKey>, Box<dyn crypto::PacketKey>)> {
        self.0.early_crypto()
    }
    fn early_data_accepted(&self) -> Option<bool> {
        self.0.early_data_accepted()
    }
    fn is_handshaking(&self) -> bool {
        self.0.is_handshaking()
    }
    fn read_handshake(&mut self, b: &[u8]) -> Result<bool, noq_proto::TransportError> {
        self.0.read_handshake(b)
    }
    fn transport_parameters(
        &self,
    ) -> Result<
        Option<noq_proto::transport_parameters::TransportParameters>,
        noq_proto::TransportError,
    > {
        self.0.transport_parameters()
    }
    fn write_handshake(&mut self, b: &mut Vec<u8>) -> Option<Keys> {
        self.0.write_handshake(b)
    }
    fn next_1rtt_keys(&mut self) -> Option<crypto::KeyPair<Box<dyn crypto::PacketKey>>> {
        self.0.next_1rtt_keys()
    }
    fn is_valid_retry(&self, c: ConnectionId, h: &[u8], p: &[u8]) -> bool {
        self.0.is_valid_retry(mixed(&self.1, c), h, p)
    }
    fn export_keying_material(
        &self,
        o: &mut [u8],
        l: &[u8],
        c: &[u8],
    ) -> Result<(), crypto::ExportKeyingMaterialError> {
        self.0.export_keying_material(o, l, c)
    }
}
struct C(QuicClientConfig, Secret);
impl crypto::ClientConfig for C {
    fn start_session(
        &self,
        _v: u32,
        n: &str,
        p: &noq_proto::transport_parameters::TransportParameters,
    ) -> Result<Box<dyn Session>, noq::ConnectError> {
        // fully-qualified so that Arc<Self> is not needed
        Ok(Box::new(S(
            crypto::ClientConfig::start_session(&self.0, V1, n, p)?,
            self.1,
        )))
    }
}
struct Sv(QuicServerConfig, Secret);
impl crypto::ServerConfig for Sv {
    fn initial_keys(&self, v: u32, c: ConnectionId) -> Result<Keys, crypto::UnsupportedVersion> {
        if v != VER {
            return Err(crypto::UnsupportedVersion);
        }
        crypto::ServerConfig::initial_keys(&self.0, V1, mixed(&self.1, c))
    }
    fn retry_tag(&self, _v: u32, c: ConnectionId, p: &[u8]) -> [u8; 16] {
        crypto::ServerConfig::retry_tag(&self.0, V1, mixed(&self.1, c), p)
    }
    fn start_session(
        &self,
        _v: u32,
        p: &noq_proto::transport_parameters::TransportParameters,
    ) -> Box<dyn Session> {
        Box::new(S(
            crypto::ServerConfig::start_session(&self.0, V1, p),
            self.1,
        ))
    }
}
#[derive(Debug)]
struct Pin(Vec<u8>, Arc<CryptoProvider>);
impl Pin {
    fn chk(&self, c: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        if c.as_ref() == self.0 {
            Ok(())
        } else {
            Err(rustls::Error::General("wrong key".into()))
        }
    }
    fn sig(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        assert_eq!(d.scheme, SignatureScheme::ML_DSA_65);
        rustls::crypto::verify_tls13_signature_with_raw_key(
            m,
            &SubjectPublicKeyInfoDer::from(c.as_ref()),
            d,
            &self.1.signature_verification_algorithms,
        )
    }
}
impl rustls::client::danger::ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        e: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        self.chk(e)?;
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_65]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
impl rustls::server::danger::ClientCertVerifier for Pin {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        e: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        self.chk(e)?;
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_65]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
fn key(p: &CryptoProvider) -> (Arc<CertifiedKey>, Vec<u8>) {
    let kp = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
    let der = kp.to_pkcs8v1().unwrap();
    let spki = AsDer::<aws_lc_rs::encoding::PublicKeyX509Der>::as_der(kp.public_key())
        .unwrap()
        .as_ref()
        .to_vec();
    let sk = p
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            der.as_ref().to_vec(),
        )))
        .unwrap();
    (
        Arc::new(CertifiedKey::new(
            vec![CertificateDer::from(spki.clone())],
            sk,
        )),
        spki,
    )
}
fn ecfg(v: u32) -> EndpointConfig {
    let mut e = EndpointConfig::default();
    e.supported_versions(vec![v]);
    e
}
fn probe(name: &str, to: std::net::SocketAddr, pkt: &[u8]) {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(Duration::from_millis(700)))
        .unwrap();
    s.send_to(pkt, to).unwrap();
    let mut b = [0; 2000];
    match s.recv(&mut b) {
        Ok(n) => println!(
            "{name}: ANSWERED {n} bytes, leaks private version: {}",
            b[..n].windows(4).any(|w| w == VER.to_be_bytes())
        ),
        Err(_) => println!("{name}: silent"),
    }
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let p = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let (sk, spk) = key(&p);
    let (ck, cpk) = key(&p);
    println!("ML-DSA-65 public key (SPKI): {} bytes", spk.len());
    let secret = [7u8; 32];
    let st = rustls::ServerConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(Pin(cpk, p.clone())))
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(sk),
        ));
    let sc = noq::ServerConfig::with_crypto(Arc::new(Sv(QuicServerConfig::try_from(st)?, secret)));
    let server = Endpoint::new(
        ecfg(VER),
        Some(sc),
        UdpSocket::bind("127.0.0.1:0")?,
        noq::default_runtime().unwrap(),
    )?;
    let addr = server.local_addr()?;
    let s2 = server.clone();
    tokio::spawn(async move {
        while let Some(i) = s2.accept().await {
            tokio::spawn(async move {
                if let Ok(c) = i.await {
                    println!("server: client key seen = {}", c.peer_identity().is_some());
                    while let Ok(d) = c.read_datagram().await {
                        let _ = c.send_datagram(d);
                    }
                }
            });
        }
    });
    let mk = |sec: Secret, ver: u32| -> anyhow::Result<(Endpoint, noq::ClientConfig)> {
        let ct = rustls::ClientConfig::builder_with_provider(p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pin(spk.clone(), p.clone())))
            .with_client_cert_resolver(Arc::new(
                rustls::client::AlwaysResolvesClientRawPublicKeys::new(ck.clone()),
            ));
        let mut cc = noq::ClientConfig::new(Arc::new(C(QuicClientConfig::try_from(ct)?, sec)));
        cc.version(ver);
        Ok((
            Endpoint::new(
                ecfg(ver),
                None,
                UdpSocket::bind("127.0.0.1:0")?,
                noq::default_runtime().unwrap(),
            )?,
            cc,
        ))
    };
    let (e, cc) = mk(secret, VER)?;
    let c = e.connect_with(cc, addr, "mesh")?.await?;
    c.send_datagram(b"hello"[..].to_vec().into())?;
    println!(
        "right secret: connected, echo {:?}",
        c.read_datagram().await?
    );
    let hd = c
        .handshake_data()
        .unwrap()
        .downcast::<crypto::rustls::HandshakeData>()
        .unwrap();
    println!("handshake data: {:?}", hd.negotiated_key_exchange_group);
    println!(
        "handshake bytes: client sent {}, received {}; udp datagrams {}/{}",
        c.stats().udp_tx.bytes,
        c.stats().udp_rx.bytes,
        c.stats().udp_tx.datagrams,
        c.stats().udp_rx.datagrams
    );
    println!(
        "inner datagram room at current MTU: {:?}",
        c.max_datagram_size()
    );
    let (e2, cc2) = mk([8; 32], VER)?;
    let r = tokio::time::timeout(Duration::from_secs(4), e2.connect_with(cc2, addr, "mesh")?).await;
    println!(
        "wrong secret: {}",
        if r.is_err() {
            "no answer, timed out".into()
        } else {
            format!("{:?}", r.unwrap().err())
        }
    );
    tokio::task::spawn_blocking(move || {
        let mk = |v: u32| {
            let mut b = vec![0xc3u8];
            b.extend(v.to_be_bytes());
            b.push(8);
            b.extend([1; 8]);
            b.push(8);
            b.extend([2; 8]);
            b.push(0);
            b.extend([0x44, 0x96]);
            b.resize(1200, 0x55);
            b
        };
        probe("probe, ordinary QUIC v1", addr, &mk(1));
        probe("probe, private version but junk", addr, &mk(VER));
        let mut sh = vec![0x41u8];
        sh.extend(vec![0x9a; 199]);
        probe("probe, short-header junk", addr, &sh);
        probe("probe, plain junk", addr, &[0u8; 100]);
        let mut f = vec![0xc3u8];
        f.extend(VER.to_be_bytes());
        f.push(2);
        f.extend([1; 2]);
        f.push(8);
        f.extend([2; 8]);
        f.push(0);
        f.extend([0x44, 0x96]);
        f.resize(1200, 0x55);
        probe("probe, private version, short CID", addr, &f);
    })
    .await?;
    Ok(())
}
