use std::borrow::Cow;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use noq::crypto::rustls::QuicServerConfig;
use seedling_protocol::actor::Actor;
use seedling_protocol::client::ClientError;
use seedling_protocol::tls;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::watch;
use uuid::Uuid;
use web_transport_noq::http::StatusCode;
use web_transport_noq::{Request, ServerError, Session};

use crate::EventBroker;
use crate::state::{AppState, WtTokens};
use crate::web_sessions::{HeartbeatOutcome, SafetyMode, WebSessionEntry};
use crate::wt_cert::Identity;
use crate::{proxy, state};

/// The TLS configuration the WebTransport endpoint serves with.
///
/// Assembled here, rather than taken from web-transport-noq's own helper, so that the
/// key exchange groups are the ones this process chose: the helper's provider
/// is whichever its Cargo features resolve to, which would quietly settle the
/// matter the key exchange section of the spec decides.
// spec: WEB#webtransport-key-exchange
fn tls_config(identity: &Identity) -> rustls::ServerConfig {
    let Identity { certificate, key } = identity.clone();
    let mut tls = rustls::ServerConfig::builder_with_provider(tls::server_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("the provider supports TLS 1.3")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("the identity's certificate and private key go together");
    tls.key_log = Arc::new(rustls::KeyLogFile::new());
    tls.alpn_protocols = vec![web_transport_noq::ALPN.into()];
    tls
}

fn server_config(identity: &Identity) -> noq::ServerConfig {
    let quic = QuicServerConfig::try_from(tls_config(identity))
        .expect("the provider supports QUIC's initial cipher suite");
    noq::ServerConfig::with_crypto(Arc::new(quic))
}

/// Bind the WebTransport endpoint for `addr` with the current certificate.
// spec: WEB#listen-addresses
pub fn bind_wt_endpoint(addr: SocketAddr, identity: &Identity) -> std::io::Result<noq::Endpoint> {
    // noq's own helper would have a listener on an IPv6 wildcard take IPv4
    // too, on a platform that otherwise keeps them apart.
    let socket = UdpSocket::bind(addr)?;
    noq::Endpoint::new(
        noq::EndpointConfig::default(),
        Some(server_config(identity)),
        socket,
        Arc::new(noq::TokioRuntime),
    )
}

/// Serve WebTransport sessions on a bound endpoint, presenting the new
/// certificate to new sessions whenever `rotation_rx` fires.
// spec: WEB#request-relay
pub async fn run_wt_server(
    endpoint: noq::Endpoint,
    addr: SocketAddr,
    state: AppState,
    mut rotation_rx: watch::Receiver<()>,
) {
    tracing::info!(%addr, "WT server listening");
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    tracing::error!(%addr, "WT endpoint closed; no more sessions are served on it");
                    return;
                };
                let state2 = state.clone();
                tokio::spawn(async move {
                    handle_incoming(incoming, state2).await;
                });
            }
            Ok(()) = rotation_rx.changed() => {
                // spec: WEB#webtransport-certificate
                // The socket is kept and established sessions carry on: only
                // connections accepted from here take the new configuration.
                let identity = state.cert_store.read().current_identity();
                endpoint.set_server_config(Some(server_config(&identity)));
                tracing::info!(%addr, "WT certificate rotated");
            }
        }
    }
}

/// Take a session request to an established session and the actor its token was
/// issued to, or refuse it.
// spec: WEB#session-establishment
async fn establish(incoming: noq::Incoming, tokens: &WtTokens) -> Option<(Session, Arc<Actor>)> {
    let request = async { Request::accept(incoming.await?).await }
        .await
        .inspect_err(|e: &ServerError| tracing::debug!("WT incoming session error: {e}"))
        .ok()?;

    // Only accept the /wt path, exactly: `/wtx` and `/wt/x` are other paths.
    if request.url.path() != "/wt" {
        refuse(request, StatusCode::NOT_FOUND).await;
        return None;
    }

    let actor = request
        .url
        .query_pairs()
        .find(|(name, _)| name == "t")
        .and_then(|(_, token)| state::consume_wt_token(tokens, &token));
    let Some(actor) = actor else {
        tracing::debug!("WT session rejected: missing or invalid token");
        refuse(request, StatusCode::FORBIDDEN).await;
        return None;
    };

    match request.ok().await {
        Ok(session) => Some((session, actor)),
        Err(e) => {
            tracing::debug!("WT session accept error: {e}");
            None
        }
    }
}

async fn refuse(request: Request, status: StatusCode) {
    if let Err(e) = request.reject(status).await {
        tracing::debug!(%status, "WT session refusal not delivered: {e}");
    }
}

async fn handle_incoming(incoming: noq::Incoming, state: AppState) {
    let Some((conn, actor)) = establish(incoming, &state.wt_tokens).await else {
        return;
    };

    tracing::info!(
        actor_kind = ?actor.kind,
        actor_id = ?actor.id,
        "WT session established"
    );

    // spec: WEB#session-tracking
    let session_id = Uuid::new_v4();
    let connected_at = jiff::Timestamp::now();
    // spec: UI#guarded-controls
    // Sessions register as `read` until the browser's first heartbeat reports
    // its current mode (the elevation is sessionStorage-backed, so a refresh
    // can resume in `write` or `dangerous`). This matches the server-side
    // default and means peers can never see an elevated mode that the
    // operator hasn't actually opted into for *this* WT session.
    let initial_mode = SafetyMode::default();
    state.web_sessions.insert(WebSessionEntry {
        id: session_id,
        connected_at,
        // spec: WEB#session-tracking
        last_seen: connected_at,
        actor: Arc::clone(&actor),
        safety_mode: initial_mode,
    });
    state
        .event_broker
        .publish(Arc::from(
            json!({
                "type": "WebSessionStarted",
                "timestamp": connected_at.to_string(),
                "session_id": session_id.to_string(),
                "safety_mode": initial_mode.as_str(),
            })
            .to_string()
            .as_str(),
        ))
        .await;

    // spec: WEB#request-relay
    // spec: UI#event-feed
    // spec: UI#operator-capabilities
    // spec: WEB#shell-relay
    while let Ok((mut wt_send, wt_recv)) = conn.accept_bi().await {
        let state3 = state.clone();
        let actor2 = Arc::clone(&actor);
        let conn2 = conn.clone();
        tokio::spawn(async move {
            let mut peeked = match proxy::peek_request(wt_recv, &actor2).await {
                Ok(p) => p,
                // spec: WEB#request-relay
                Err(proxy::PeekError::Invalid(why)) => {
                    tracing::debug!("request refused: {why}");
                    let _ = wt_send
                        .write_all(&proxy::invalid_request_response(&why))
                        .await;
                    let _ = wt_send.shutdown().await;
                    return;
                }
                Err(e) => {
                    tracing::debug!("peek request failed: {e}");
                    return;
                }
            };

            // spec: WEB#session-tracking
            if peeked.method == "/connected-clients/heartbeat" {
                let now = jiff::Timestamp::now();
                // spec: UI#guarded-controls
                let reported_mode = parse_heartbeat_mode(&peeked.modified_line);
                let outcome = state3.web_sessions.touch(&session_id, now, reported_mode);
                if let HeartbeatOutcome::Alive {
                    mode_change: Some(new_mode),
                } = outcome
                {
                    state3
                        .event_broker
                        .publish(Arc::from(
                            json!({
                                "type": "WebSessionModeChanged",
                                "timestamp": now.to_string(),
                                "session_id": session_id.to_string(),
                                "safety_mode": new_mode.as_str(),
                            })
                            .to_string()
                            .as_str(),
                        ))
                        .await;
                }
                let response = json!({
                    "result": {
                        "alive": outcome.alive(),
                        "now": now.to_string(),
                        // spec: UI#guarded-controls
                        // Echoing the session id lets the browser identify
                        // its own row in /connected-clients/list and skip
                        // it when computing peer-elevation warnings.
                        "session_id": session_id.to_string(),
                    }
                });
                let _ = wt_send
                    .write_all((response.to_string() + "\n").as_bytes())
                    .await;
                let _ = wt_send.shutdown().await;
                return;
            }

            // spec: WEB#connected-clients
            if peeked.method == "/connected-clients/list" {
                let web = state3.web_sessions.list();
                let shells = listed(
                    state3.daemon.request("/shells/list", json!({})).await,
                    "shells",
                );
                let forwards = listed(
                    state3.daemon.request("/forwards/list", json!({})).await,
                    "forwards",
                );
                let actors = state3.actor_activity.list_recent();
                let response = match (shells, forwards) {
                    (Ok(shells), Ok(forwards)) => json!({
                        "result": {
                            "web": web,
                            "shells": shells,
                            "forwards": forwards,
                            "actors": actors,
                        }
                    }),
                    // spec: WEB#connected-clients
                    // An empty list would claim nothing is connected.
                    (Err(e), _) | (_, Err(e)) => json!({
                        "error": { "code": "daemon_unavailable", "message": e }
                    }),
                };
                let _ = wt_send
                    .write_all((response.to_string() + "\n").as_bytes())
                    .await;
                let _ = wt_send.shutdown().await;
                return;
            }

            if peeked.method == "/events/subscribe" {
                let _ = wt_send.write_all(b"{\"result\":{}}\n").await;
                state3.event_broker.serve_client(wt_send).await;
                return;
            }

            // Intercept /shells/start and /volumes/shell: the daemon opens
            // server-initiated uni streams (stdout, stderr) that must be
            // forwarded as WT uni streams with an 8-byte BE stream ID prefix so
            // the browser can demux them.
            // spec: WEB#shell-relay, UI#shells
            if peeked.method == "/shells/start" || peeked.method == "/volumes/shell" {
                crate::shell::handle_shell_start(state3, conn2, wt_send, peeked).await;
                return;
            }

            /// A method the web interface answers itself. Named here alone:
            /// one added without an answer below does not compile, where a
            /// second list of the names would have it answered as another.
            enum Own {
                GithubFolder,
                ArchiveUnpack,
                About,
            }

            // spec: WEB#github-folders
            // spec: WEB#definition-archives
            // spec: WEB#about
            let own = match peeked.method.as_str() {
                "/github/folder" => Some(Own::GithubFolder),
                "/archive/unpack" => Some(Own::ArchiveUnpack),
                "/about" => Some(Own::About),
                _ => None,
            };
            if let Some(own) = own {
                crate::own_method::finish_request(&mut peeked.remaining).await;
                // Borrowed for the one whose response is the same every time.
                let response: Cow<'static, str> = match own {
                    Own::GithubFolder => Cow::Owned(
                        crate::github::folder(&state3.github, &peeked.modified_line)
                            .await
                            .to_string(),
                    ),
                    Own::ArchiveUnpack => {
                        Cow::Owned(crate::archive::unpack(&peeked.modified_line).to_string())
                    }
                    Own::About => Cow::Borrowed(crate::about::about()),
                };
                let _ = wt_send.write_all(response.as_bytes()).await;
                let _ = wt_send.write_all(b"\n").await;
                let _ = wt_send.shutdown().await;
                return;
            }

            // spec: WEB#request-relay
            if let Some(response) = proxy::unrelayable_method_response(&peeked.method) {
                let _ = wt_send.write_all(&response).await;
                let _ = wt_send.shutdown().await;
                return;
            }

            // Intercept /logs/stream: the daemon opens a server-initiated uni
            // stream to push entries, which the transparent proxy cannot forward.
            // Accept that uni stream here and relay entries over the WT bidi send.
            if peeked.method == "/logs/stream" {
                match state3.daemon.start_log_stream(&peeked.modified_line).await {
                    Ok((_log_client, mut log_recv)) => {
                        let _ = wt_send.write_all(b"{\"result\":{}}\n").await;
                        // Only send FIN on clean daemon EOF; on client abort (STOP_SENDING)
                        // just drop wt_send to send RESET_STREAM instead of an invalid FIN.
                        if tokio::io::copy(&mut log_recv, &mut wt_send).await.is_ok() {
                            let _ = wt_send.shutdown().await;
                        }
                        // _log_client dropped here — dedicated connection closed cleanly.
                    }
                    Err(e) => {
                        tracing::error!("log stream setup failed: {e}");
                        // A rejection by the daemon is the daemon's answer, not
                        // a gateway failure: relay its code and message so the
                        // browser can tell "no such app" from "daemon down".
                        let msg = match &e {
                            ClientError::Api { code, message } => serde_json::json!({
                                "error": { "code": code, "message": message }
                            }),
                            _ => serde_json::json!({
                                "error": { "code": "daemon_unavailable", "message": e.to_string() }
                            }),
                        };
                        let _ = wt_send.write_all((msg.to_string() + "\n").as_bytes()).await;
                        let _ = wt_send.shutdown().await;
                    }
                }
                return;
            }

            match state3.daemon.open_bi().await {
                Ok(crate::daemon::DaemonBi {
                    send: mut daemon_send,
                    recv: mut daemon_recv,
                    ..
                }) => {
                    if let Err(e) = proxy::proxy_from_peeked(
                        &mut wt_send,
                        peeked,
                        &mut daemon_send,
                        &mut daemon_recv,
                    )
                    .await
                    {
                        tracing::debug!("proxy stream: {e}");
                    }
                }
                Err(e) => {
                    tracing::error!("daemon stream open failed: {e}");
                    let _ = wt_send
                        .write_all(b"{\"error\":{\"code\":\"daemon_unavailable\",\"message\":\"daemon connection failed\"}}\n")
                        .await;
                    let _ = wt_send.shutdown().await;
                }
            }
        });
    }

    // Only the removal that actually took the session out announces it: the
    // reaper may already have dropped this session and published its stop,
    // and a second event for the same id makes a client see two closes.
    if state.web_sessions.remove(&session_id) {
        // spec: WEB#session-tracking
        state
            .event_broker
            .publish(Arc::from(
                json!({
                    "type": "WebSessionStopped",
                    "timestamp": jiff::Timestamp::now().to_string(),
                    "session_id": session_id.to_string(),
                })
                .to_string()
                .as_str(),
            ))
            .await;
    }
}

// spec: UI#guarded-controls
/// Extract the optional `safety_mode` field from a heartbeat request body.
/// `peeked_line` is the JSON wire bytes after actor injection — the
/// `safety_mode` value sits under `params`. Unknown or absent values fall back
/// to `read` so a malformed client can never silently elevate the recorded
/// mode for its session.
/// The `member` array of a daemon list response, or why it could not be read.
// spec: WEB#connected-clients
fn listed(
    response: Result<serde_json::Value, ClientError>,
    member: &str,
) -> Result<serde_json::Value, String> {
    let value = response.map_err(|e| format!("cannot read {member} from the daemon: {e}"))?;
    match value.get(member) {
        Some(list @ serde_json::Value::Array(_)) => Ok(list.clone()),
        _ => Err(format!(
            "the daemon's {member} list holds no {member} array"
        )),
    }
}

fn parse_heartbeat_mode(peeked_line: &[u8]) -> Option<SafetyMode> {
    let value: serde_json::Value = serde_json::from_slice(peeked_line).ok()?;
    let raw = value.get("params")?.get("safety_mode")?.as_str();
    Some(SafetyMode::parse(raw))
}

/// Background task: drop web sessions whose `last_seen` has aged past the
/// stale cutoff and emit `WebSessionStopped` events for each so other clients
/// see the change without polling.
// spec: WEB#session-tracking
pub async fn run_session_reaper(
    sessions: Arc<crate::web_sessions::WebSessionRegistry>,
    event_broker: Arc<EventBroker>,
) {
    let mut ticker = tokio::time::interval(crate::web_sessions::REAPER_TICK);
    // Skip the immediate first tick — fresh sessions can never be stale at
    // startup and the message is just noise.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let now = jiff::Timestamp::now();
        let stale = sessions.reap_stale(now);
        for id in stale {
            tracing::info!(session_id = %id, "reaped stale web session");
            event_broker
                .publish(Arc::from(
                    json!({
                        "type": "WebSessionStopped",
                        "timestamp": now.to_string(),
                        "session_id": id.to_string(),
                    })
                    .to_string()
                    .as_str(),
                ))
                .await;
        }
    }
}

/// Background task: check for cert rotation every hour.
// spec: WEB#webtransport-certificate
pub async fn run_cert_rotation(
    cert_store: Arc<parking_lot::RwLock<crate::wt_cert::CertStore>>,
    rotation_tx: watch::Sender<()>,
) {
    loop {
        tokio::time::sleep(crate::wt_cert::ROTATION_TICK).await;
        let rotated = cert_store.write().rotate_if_needed();
        if rotated {
            let _ = rotation_tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{
        ClientConnection, DigitallySignedStruct, NamedGroup, ProtocolVersion, ServerConnection,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    };
    use serde_json::json;

    use super::*;

    // spec: WEB#connected-clients
    #[test]
    fn a_list_the_daemon_could_not_give_is_an_error_not_an_empty_list() {
        assert_eq!(
            listed(Ok(json!({ "shells": [1] })), "shells").unwrap(),
            json!([1])
        );
        assert!(listed(Ok(json!({})), "shells").is_err());
        assert!(listed(Err(ClientError::Protocol("closed".into())), "forwards").is_err());
    }

    // spec: WEB#webtransport-key-exchange
    #[test]
    fn the_webtransport_endpoint_supports_the_hybrid_group_and_x25519() {
        let identity = crate::wt_cert::CertStore::new().current_identity();
        let groups: Vec<_> = tls_config(&identity)
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        for group in [NamedGroup::X25519MLKEM768, NamedGroup::X25519] {
            assert!(groups.contains(&group), "{group:?} missing from {groups:?}");
        }
    }

    /// Accept whatever certificate the endpoint presents: the browser checks
    /// it by hash, and this test is about the handshake around it.
    #[derive(Debug)]
    struct AcceptAnyCertificate;

    impl ServerCertVerifier for AcceptAnyCertificate {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            tls::verify_tls12_signature(message, cert, dss)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &tls::provider().signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            tls::signature_schemes()
        }
    }

    // The configuration is assembled here rather than by web-transport-noq, so a
    // handshake against it is run in full: it proves the certificate and key
    // go together, that the hybrid group is what a browser offering it gets,
    // and that the WebTransport protocol name is agreed.
    // spec: WEB#webtransport-key-exchange
    #[test]
    fn a_browser_handshake_settles_on_the_hybrid_group_and_the_protocol_name() {
        let identity = crate::wt_cert::CertStore::new().current_identity();
        let mut server =
            ServerConnection::new(Arc::new(tls_config(&identity))).expect("server connection");

        let mut client_config = rustls::ClientConfig::builder_with_provider(tls::provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("the provider supports TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate))
            .with_no_client_auth();
        client_config.alpn_protocols = vec![web_transport_noq::ALPN.into()];
        let mut client = ClientConnection::new(
            Arc::new(client_config),
            "seedling-web".try_into().expect("a DNS name"),
        )
        .expect("client connection");

        while client.is_handshaking() || server.is_handshaking() {
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).expect("write to memory");
            }
            server.read_tls(&mut wire.as_slice()).expect("read");
            server.process_new_packets().expect("server handshake");

            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).expect("write to memory");
            }
            client.read_tls(&mut wire.as_slice()).expect("read");
            client.process_new_packets().expect("client handshake");
        }

        assert_eq!(
            client
                .negotiated_key_exchange_group()
                .expect("a group")
                .name(),
            NamedGroup::X25519MLKEM768
        );
        assert_eq!(
            client.alpn_protocol(),
            Some(web_transport_noq::ALPN.as_bytes())
        );
        assert_eq!(client.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    }

    /// Serve sessions the way the endpoint does, echoing each stream back.
    fn echo_server(identity: &Identity) -> (noq::Endpoint, Arc<WtTokens>) {
        let endpoint =
            bind_wt_endpoint("127.0.0.1:0".parse().unwrap(), identity).expect("endpoint");
        let tokens = Arc::new(WtTokens::default());
        let (accepting, issued) = (endpoint.clone(), Arc::clone(&tokens));
        tokio::spawn(async move {
            while let Some(incoming) = accepting.accept().await {
                let issued = Arc::clone(&issued);
                tokio::spawn(async move {
                    let Some((session, _)) = establish(incoming, &issued).await else {
                        return;
                    };
                    while let Ok((mut send, mut recv)) = session.accept_bi().await {
                        let _ = tokio::io::copy(&mut recv, &mut send).await;
                        let _ = send.shutdown().await;
                    }
                });
            }
        });
        (endpoint, tokens)
    }

    async fn open_session(
        endpoint: &noq::Endpoint,
        hash: &str,
        path: &str,
    ) -> Result<Session, web_transport_noq::ClientError> {
        let hash = (0..hash.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hash[i..i + 2], 16).expect("hex"))
            .collect();
        let url = format!("https://{}{path}", endpoint.local_addr().unwrap());
        web_transport_noq::ClientBuilder::new()
            .with_server_certificate_hashes(vec![hash])
            .expect("client")
            .connect(url.parse::<reqwest::Url>().expect("a URL"))
            .await
    }

    async fn echo(session: &Session, sent: &[u8]) -> Vec<u8> {
        let (mut send, mut recv) = session.open_bi().await.expect("open stream");
        send.write_all(sent).await.expect("write");
        send.finish().expect("finish");
        recv.read_to_end(1024).await.expect("read")
    }

    fn refusal(result: Result<Session, web_transport_noq::ClientError>) -> StatusCode {
        match result {
            Err(web_transport_noq::ClientError::HttpError(
                web_transport_noq::ConnectError::ErrorStatus(response),
            )) => response.status,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    // spec: WEB#session-establishment
    #[tokio::test]
    async fn a_session_needs_the_session_path_and_an_unspent_token() {
        let store = crate::wt_cert::CertStore::new();
        let hash = &store.cert_hashes()[0];
        let (endpoint, tokens) = echo_server(&store.current_identity());
        let token = state::issue_wt_token(&tokens, Arc::new(Actor::default()));

        for path in ["/", "/wtx", "/wt/x"] {
            let result = open_session(&endpoint, hash, &format!("{path}?t={token}")).await;
            assert_eq!(refusal(result), StatusCode::NOT_FOUND, "{path}");
        }
        for path in ["/wt", "/wt?t=", "/wt?t=unknown", "/wt?token=unknown"] {
            let result = open_session(&endpoint, hash, path).await;
            assert_eq!(refusal(result), StatusCode::FORBIDDEN, "{path}");
        }

        let path = format!("/wt?t={token}");
        let session = open_session(&endpoint, hash, &path).await.expect("session");
        assert_eq!(echo(&session, b"hello").await, b"hello");

        let again = open_session(&endpoint, hash, &path).await;
        assert_eq!(
            refusal(again),
            StatusCode::FORBIDDEN,
            "a token is spent once"
        );
    }

    // spec: WEB#webtransport-certificate
    #[tokio::test]
    async fn a_new_certificate_serves_new_sessions_and_leaves_established_ones_be() {
        let (before, after) = (
            crate::wt_cert::CertStore::new(),
            crate::wt_cert::CertStore::new(),
        );
        let (endpoint, tokens) = echo_server(&before.current_identity());
        let address = endpoint.local_addr().unwrap();
        let path = || {
            let token = state::issue_wt_token(&tokens, Arc::new(Actor::default()));
            format!("/wt?t={token}")
        };
        let established = open_session(&endpoint, &before.cert_hashes()[0], &path())
            .await
            .expect("a session on the first certificate");

        endpoint.set_server_config(Some(server_config(&after.current_identity())));

        open_session(&endpoint, &before.cert_hashes()[0], &path())
            .await
            .expect_err("the first certificate is no longer presented");
        let new = open_session(&endpoint, &after.cert_hashes()[0], &path())
            .await
            .expect("a session on the new certificate");
        assert_eq!(echo(&new, b"new").await, b"new");
        assert_eq!(echo(&established, b"old").await, b"old");
        assert_eq!(endpoint.local_addr().unwrap(), address);
    }
}
