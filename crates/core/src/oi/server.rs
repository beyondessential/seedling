use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use noq::Endpoint;
use rustls::ServerConfig as TlsServerConfig;
use serde_json::json;
use tokio::sync::Semaphore;
use tracing::Instrument;

use seedling_protocol::{
    OI_ALPN,
    actor::Actor,
    error::{ErrorCode, OiError},
    events::{EventReceiver, EventSenderWithActor, OiEvent, PublishedEvent},
    keys::{self, IdentityKey},
    tls,
};

use super::{
    auth::{SeedlingClientVerifier, TrustedKeys},
    forwards::{
        Delivery,
        session::{forward_port_session, handle_forward_stream},
    },
    handler::{RequestCtx, dispatch, dispatch_mesh},
    shells::{open_shell_session, open_volume_shell_session},
    state::OiState,
};

/// Default maximum number of concurrently active bidirectional streams.
pub const DEFAULT_MAX_STREAMS: usize = 64;

/// Maximum size of a request body read.
const MAX_REQUEST_SIZE: usize = seedling_protocol::REQUEST_LIMIT;

/// Default OI listen port.
pub const DEFAULT_PORT: u16 = 7891;

fn build_tls_config(key: &IdentityKey, trusted: TrustedKeys) -> TlsServerConfig {
    use rustls::server::AlwaysResolvesServerRawPublicKeys;

    let resolver = Arc::new(AlwaysResolvesServerRawPublicKeys::new(
        key.to_certified_key(),
    ));

    let client_verifier = Arc::new(SeedlingClientVerifier { trusted });

    let mut tls_config = TlsServerConfig::builder_with_provider(tls::server_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("the provider supports TLS 1.3")
        .with_client_cert_verifier(client_verifier)
        .with_cert_resolver(resolver);

    tls_config.key_log = Arc::new(rustls::KeyLogFile::new());
    // spec: TRN#connection
    tls_config.alpn_protocols = vec![OI_ALPN.to_vec()];

    tls_config
}

pub(crate) fn extract_client_fp(conn: &noq::Connection) -> Option<String> {
    let id = conn.peer_identity()?;
    let certs = id
        .downcast::<Vec<rustls_pki_types::CertificateDer<'static>>>()
        .ok()?;
    certs.first().map(|c| keys::fingerprint(c.as_ref()))
}

/// The actor a control request names, or `None` when it names none.
///
/// A malformed `actor` is refused rather than replaced: attributing the
/// request to someone the client did not name would record a fiction.
// spec: WIRE#actor-attribution
fn request_actor(request: &serde_json::Value) -> Result<Option<Actor>, OiError> {
    let Some(actor) = request.get("actor") else {
        return Ok(None);
    };
    let invalid = |why: String| OiError::new(ErrorCode::RequirementsInvalid, why);
    let members = actor
        .as_object()
        .ok_or_else(|| invalid("actor must be an object".to_owned()))?;
    let member = |name: &str| -> Result<Option<String>, OiError> {
        match members.get(name) {
            None => Ok(None),
            Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(invalid(format!("actor.{name} must be a string"))),
        }
    };
    Ok(Some(Actor {
        kind: member("kind")?,
        id: member("id")?,
        display: member("display")?,
        session: member("session")?,
    }))
}

/// The actor a request is attributed to: the one it names, or else the one
/// its client's identity gives.
// spec: WIRE#actor-attribution
fn resolve_actor(
    state: &OiState,
    conn: &noq::Connection,
    request: &serde_json::Value,
) -> Result<Arc<Actor>, OiError> {
    Ok(match request_actor(request)? {
        Some(actor) => Arc::new(actor),
        None => synthesise_actor(state, extract_client_fp(conn).as_deref()),
    })
}

/// Serialise an error response.
fn error_response(e: &OiError) -> Vec<u8> {
    serde_json::to_vec(&json!({ "error": { "code": e.code, "message": e.message } }))
        .expect("response serialisation never fails")
}

// spec: WIRE#actor-attribution
fn synthesise_actor(state: &OiState, fp: Option<&str>) -> Arc<Actor> {
    let id = fp.map(str::to_owned);
    let display = fp
        .and_then(|f| {
            let f = f.to_owned();
            state
                .db
                .call(move |db| super::auth::get_label(db, &f).ok().flatten())
        })
        .or_else(|| id.clone());
    Arc::new(Actor {
        kind: Some("ctl".to_owned()),
        id,
        display,
        session: None,
    })
}

/// Write the server's SPKI fingerprint (hex, newline-terminated) to
/// `oi.fingerprint` in the data directory.
// spec: TRN#server-identity
fn publish_fingerprint(data_dir: &Path, fingerprint: &str) -> std::io::Result<()> {
    std::fs::write(data_dir.join("oi.fingerprint"), format!("{fingerprint}\n"))
}

// spec: TRN#connection
// spec: TRN#server-identity
// spec: TRN#client-authentication
// spec: TRN#listen-addresses
pub async fn run(
    state: Arc<OiState>,
    addrs: &[SocketAddr],
    data_dir: &Path,
    max_streams: usize,
) -> Result<(String, Vec<Endpoint>), Box<dyn std::error::Error + Send + Sync>> {
    let key_path = data_dir.join("oi.key");
    let key = keys::load_or_generate(&key_path)?;
    let fingerprint = key.fingerprint().to_owned();

    tracing::info!("OI SPKI fingerprint: {fingerprint}");
    state.spki_fingerprint.set(fingerprint.clone()).ok();

    // Publish the fingerprint so a co-located process (e.g. seedling-web) can
    // pin it without a fingerprint probe. Non-fatal: the daemon still serves if
    // the write fails; only the file-based bootstrap of co-located clients breaks.
    if let Err(e) = publish_fingerprint(data_dir, &fingerprint) {
        tracing::warn!("failed to write OI fingerprint file: {e}");
    }

    {
        let trusted_keys = Arc::clone(&state.trusted_keys);
        state
            .db
            .call(move |db| super::auth::load_from_db(db, &trusted_keys))
            .map_err(|e| format!("loading authorized keys: {e}"))?;
        let trusted_keys = Arc::clone(&state.trusted_keys);
        let data_dir = data_dir.to_owned();
        state
            .db
            .call(move |db| super::auth::import_bootstrap_file(&data_dir, db, &trusted_keys))
            .map_err(|e| format!("reading bootstrap file: {e}"))?;
    }

    if state.trusted_keys.is_empty() {
        tracing::warn!(
            "no authorized client keys — add fingerprints to {}/authorized_keys and restart",
            data_dir.display()
        );
    }

    let tls_config = build_tls_config(&key, Arc::clone(&state.trusted_keys));
    let quic_config = noq::crypto::rustls::QuicServerConfig::try_from(tls_config)?;
    let mut transport = noq::TransportConfig::default();
    // Send PING frames every 10 s so idle connections do not trip the idle
    // timeout.  As long as seedling-ctl is alive and the network is healthy,
    // PINGs reset the idle timer and the connection stays open indefinitely.
    transport.keep_alive_interval(Some(Duration::from_secs(10)));
    // 30 s: long enough that a single missed PING does not drop the
    // connection, short enough that a genuinely dead connection is detected
    // and cleaned up promptly.
    transport.max_idle_timeout(Some(
        noq::VarInt::from_u32(30_000).into(), // 30 s in ms
    ));
    // Enable QUIC datagrams for UDP port-forward relay.
    transport.datagram_receive_buffer_size(Some(65536));
    let transport = Arc::new(transport);
    // Build one server config and clone it per endpoint (cheap: all heavy
    // state is behind Arcs inside noq::ServerConfig).
    let mut base_server_config = noq::ServerConfig::with_crypto(Arc::new(quic_config));
    base_server_config.transport_config(Arc::clone(&transport));

    if std::env::var_os("SSLKEYLOGFILE").is_some() {
        tracing::warn!("SSLKEYLOGFILE is set — TLS session keys are being logged to disk");
    }

    let stream_semaphore = Arc::new(Semaphore::new(max_streams));
    tracing::info!(max_streams, "OI concurrency limit configured");

    let mut endpoints = Vec::with_capacity(addrs.len());
    for addr in addrs {
        let endpoint = Endpoint::server(base_server_config.clone(), *addr)?;
        tracing::info!("OI listening on {}", endpoint.local_addr()?);
        let ep_clone = endpoint.clone();
        tokio::spawn(accept_loop(
            endpoint,
            Arc::clone(&state),
            Arc::clone(&stream_semaphore),
        ));
        endpoints.push(ep_clone);
    }

    Ok((fingerprint, endpoints))
}

async fn accept_loop(endpoint: Endpoint, state: Arc<OiState>, stream_semaphore: Arc<Semaphore>) {
    while let Some(incoming) = endpoint.accept().await {
        let state = Arc::clone(&state);
        let stream_semaphore = Arc::clone(&stream_semaphore);
        tokio::spawn(async move {
            let peer = incoming.remote_address();
            match incoming.await {
                Ok(conn) => {
                    handle_connection(conn, peer, state, stream_semaphore).await;
                }
                Err(e) => tracing::warn!("incoming connection failed: {e}"),
            }
        });
    }
}

// spec: WIRE#control-requests
// spec: WIRE#stream-dispatch
// spec: WIRE#stream-limit
// spec: WIRE#port-forward-data
async fn handle_connection(
    conn: noq::Connection,
    peer: SocketAddr,
    state: Arc<OiState>,
    stream_semaphore: Arc<Semaphore>,
) {
    let conn_id = conn.stable_id();
    let client_fp = extract_client_fp(&conn);

    let client: String = client_fp
        .as_deref()
        .and_then(|fp| {
            let fp = fp.to_owned();
            state
                .db
                .call(move |db| super::auth::get_label(db, &fp).ok().flatten())
        })
        .or_else(|| client_fp.clone())
        .unwrap_or_else(|| "unauthenticated".to_owned());

    // spec: TRN#client-authentication — the handshake authorised this
    // connection once; the subscription is how it learns that the key it
    // was authorised with has since gone.
    let mut keys_changed = state.trusted_keys.subscribe();

    loop {
        tokio::select! {
            // spec: KEY#revoking-a-key
            Ok(()) = keys_changed.changed() => {
                // Asked afresh rather than taken from the signal, so a
                // connection that slept through several changes still sees
                // the one that matters.
                if let Some(fp) = client_fp.as_deref()
                    && !state.trusted_keys.contains(fp)
                {
                    tracing::info!(
                        fingerprint = %fp,
                        "closing a connection whose key was revoked"
                    );
                    conn.close(noq::VarInt::from_u32(0), b"key revoked");
                    break;
                }
            }
            stream_result = conn.accept_bi() => {
                match stream_result {
                    Ok(stream) => {
                        let state = Arc::clone(&state);
                        let conn = conn.clone();
                        let client = client.clone();
                        let stream_semaphore = Arc::clone(&stream_semaphore);
                        tokio::spawn(
                            handle_bidi_stream(stream, conn, state, stream_semaphore)
                                .instrument(tracing::info_span!("oi", %peer, %client)),
                        );
                    }
                    Err(noq::ConnectionError::ApplicationClosed { .. }) => break,
                    Err(e) => {
                        tracing::warn!("connection error: {e}");
                        break;
                    }
                }
            }
            datagram = conn.read_datagram() => {
                match datagram {
                    Ok(data) if data.len() >= 2 => {
                        let key = u16::from_be_bytes([data[0], data[1]]);
                        let payload = data[2..].to_vec();
                        match state.forwards.lock().deliver_datagram(conn_id, key, payload) {
                            Delivery::Delivered | Delivery::Dropped => {}
                            Delivery::RelayGone => {
                                tracing::debug!(key, "UDP relay channel closed, dropping datagram");
                            }
                            Delivery::UnknownKey => {
                                tracing::debug!(key, "datagram for unknown forward key");
                            }
                        }
                    }
                    Ok(data) => {
                        tracing::debug!(len = data.len(), "datagram too short, ignoring");
                    }
                    Err(noq::ConnectionError::ApplicationClosed { .. }) => break,
                    Err(e) => {
                        tracing::warn!("read_datagram error: {e}");
                        break;
                    }
                }
            }
        }
    }

    // spec: STS#web-interface-listeners
    state.web_listeners.close(conn_id);

    // spec: FWD#forward-lifetime — tear down all port forwards belonging to this connection.
    let entries = state.forwards.lock().remove_by_conn(conn_id);
    for entry in entries {
        let _ = entry.stop_tx.send(true);
    }
}

async fn handle_bidi_stream(
    (mut send, mut recv): (noq::SendStream, noq::RecvStream),
    conn: noq::Connection,
    state: Arc<OiState>,
    stream_semaphore: Arc<Semaphore>,
) {
    // spec: WIRE#stream-limit
    // Taken before the opening line is read, so the stream counts from when it
    // opens; the line is still read, since its kind decides how it is refused.
    let stream_permit = stream_semaphore.try_acquire().ok();

    let (line, leftover) = match read_json_line(&mut recv, 64 * 1024).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("stream read error: {e}");
            return;
        }
    };

    if line.is_empty() {
        return;
    }

    let first_obj = serde_json::from_slice::<serde_json::Value>(&line).unwrap_or_default();

    // Never the line itself: a request's params carry secrets, such as the
    // passphrase of an enrolment ticket or of a Canopy export.
    tracing::trace!(
        method = first_obj
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("-"),
        forward = first_obj
            .get("forward")
            .and_then(|v| v.as_str())
            .unwrap_or("-"),
        "bidi stream dispatch"
    );

    let forward_id = first_obj
        .get("forward")
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    // spec: WIRE#stream-limit
    let Some(stream_permit) = stream_permit else {
        tracing::warn!(
            "stream concurrency limit reached; rejecting stream \
             (adjust with --max-streams)"
        );
        state
            .event_tx
            .server_busy("stream concurrency limit reached");
        if forward_id.is_some() {
            // spec: FWD#tcp-tunnelling
            seedling_protocol::relay::abort_forward_stream(&mut send, &mut recv);
            return;
        }
        let resp = json!({
            "error": {
                "code": "server_busy",
                "message": "stream concurrency limit reached; retry after a delay",
            }
        });
        let bytes = serde_json::to_vec(&resp).expect("response serialisation never fails");
        let _ = send.write_all(&bytes).await;
        let _ = send.finish();
        return;
    };

    // spec: WIRE#port-forward-data — forward data stream, identified by the "forward" key.
    if let Some(forward_id) = forward_id {
        drop(stream_permit);
        handle_forward_stream((send, recv), forward_id, leftover, state).await;
        return;
    }

    let maybe_method = first_obj
        .get("method")
        .and_then(|m| m.as_str())
        .map(str::to_owned);

    // spec: EVT#subscription
    if maybe_method.as_deref() == Some("/events/subscribe") {
        drop(stream_permit);
        // Send the response on the bidi stream first.
        let response = serde_json::to_vec(&serde_json::json!({ "result": {} }))
            .expect("response serialisation never fails");
        if let Err(e) = send.write_all(&response).await {
            tracing::warn!("subscribe: write error: {e}");
            return;
        }
        let _ = send.finish();

        // spec: WIRE#subscription-requests
        // Open a server-initiated unidirectional stream and push events.
        let uni = match conn.open_uni().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("subscribe: open_uni failed: {e}");
                return;
            }
        };

        let rx = state.event_tx.subscribe();
        tokio::spawn(event_stream_task(Arc::clone(&state), uni, rx));
        return;
    }

    // spec: LOG#log-stream-request
    if maybe_method.as_deref() == Some("/logs/stream") {
        drop(stream_permit);
        #[derive(serde::Deserialize)]
        struct Req {
            #[serde(default)]
            params: serde_json::Value,
        }
        let params: super::logs::LogStreamParams = match serde_json::from_slice::<Req>(&line)
            .map_err(|e| format!("invalid request: {e}"))
            .and_then(|r| {
                serde_json::from_value(r.params).map_err(|e| format!("invalid params: {e}"))
            }) {
            Ok(p) => p,
            Err(e) => {
                let resp = serde_json::to_vec(&json!({
                    "error": { "code": "requirements_invalid", "message": e }
                }))
                .expect("serialisation");
                let _ = send.write_all(&resp).await;
                let _ = send.finish();
                return;
            }
        };

        let opts = match super::logs::validate_params(&state, params) {
            Ok(o) => o,
            Err(e) => {
                let resp = serde_json::to_vec(&json!({
                    "error": { "code": e.code, "message": e.message }
                }))
                .expect("serialisation");
                let _ = send.write_all(&resp).await;
                let _ = send.finish();
                return;
            }
        };

        let journal = Arc::clone(&state.driver.journal);
        let rx = match tokio::task::block_in_place(|| journal.open(opts)) {
            Ok(rx) => rx,
            Err(e) => {
                tracing::error!("failed to open journal: {e}");
                // spec: LOG#log-stream-request
                let resp = error_response(&OiError::new(
                    ErrorCode::Internal,
                    format!("cannot open the host's log store: {e}"),
                ));
                let _ = send.write_all(&resp).await;
                let _ = send.finish();
                return;
            }
        };

        let response = serde_json::to_vec(&json!({ "result": {} })).expect("serialisation");
        if let Err(e) = send.write_all(&response).await {
            tracing::warn!("logs: write error: {e}");
            return;
        }
        let _ = send.finish();

        // spec: WIRE#subscription-requests
        let uni = match conn.open_uni().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("logs: open_uni failed: {e}");
                return;
            }
        };

        tokio::spawn(super::logs::log_stream_task(Arc::clone(&state), uni, rx));
        return;
    }

    // spec: SHL#session-events
    // spec: FWD#forward-events
    // A session request is the stream's opening line alone, and the events of
    // the session it opens carry its actor.
    let is_session = matches!(
        maybe_method.as_deref(),
        Some("/shells/start" | "/volumes/shell" | "/forwards/start")
    );
    let session_events = if is_session {
        match resolve_actor(&state, &conn, &first_obj) {
            Ok(actor) => Some(EventSenderWithActor::new(state.event_tx.clone(), actor)),
            Err(refusal) => {
                let mut response = error_response(&refusal);
                response.push(b'\n');
                let _ = send.write_all(&response).await;
                let _ = send.finish();
                return;
            }
        }
    } else {
        None
    };

    // spec: SHL#concurrency
    if let (Some("/shells/start"), Some(events)) = (maybe_method.as_deref(), &session_events) {
        drop(stream_permit);
        open_shell_session(conn, send, recv, leftover, line, state, events.clone()).await;
        return;
    }

    // spec: SHL#volume-shells
    if let (Some("/volumes/shell"), Some(events)) = (maybe_method.as_deref(), &session_events) {
        drop(stream_permit);
        open_volume_shell_session(conn, send, recv, leftover, line, state, events.clone()).await;
        return;
    }

    // spec: STS#infrastructure-status
    if maybe_method.as_deref() == Some("/infra/status") {
        let result = super::handler::infra_status(&state).await;
        let response = match result {
            Ok(v) => serde_json::to_vec(&json!({ "result": v })).expect("serialisation"),
            Err(e) => serde_json::to_vec(&json!({
                "error": { "code": e.code, "message": e.message }
            }))
            .expect("serialisation"),
        };
        if let Err(e) = send.write_all(&response).await {
            tracing::warn!("stream write error: {e}");
        }
        let _ = send.finish();
        return;
    }

    // spec: FWD#requesting-a-forward — /forwards/start keeps the control stream open for the
    // duration of the forward; it must be handled outside the normal req/resp path.
    if let (Some("/forwards/start"), Some(events)) = (maybe_method.as_deref(), &session_events) {
        drop(stream_permit);
        forward_port_session(conn, send, recv, line, state, events.clone()).await;
        return;
    }

    // spec: WIRE#control-requests
    // The opening line was read up to its first line feed or a cap, so the
    // request is only whole once the rest of the stream is read.
    let rest = match read_rest(&mut recv, MAX_REQUEST_SIZE.saturating_sub(line.len())).await {
        Ok(rest) => rest,
        Err(e) => {
            let refusal = OiError::new(
                ErrorCode::RequirementsInvalid,
                format!("request cannot be read whole, or exceeds {MAX_REQUEST_SIZE} bytes: {e}"),
            );
            let _ = send.write_all(&error_response(&refusal)).await;
            let _ = send.finish();
            return;
        }
    };
    let buf = [line, rest].concat();

    // spec: WIRE#actor-attribution — extract actor from request or synthesise from client identity.
    let mut request = serde_json::from_slice::<serde_json::Value>(&buf).unwrap_or_default();
    let actor = match resolve_actor(&state, &conn, &request) {
        Ok(actor) => actor,
        Err(refusal) => {
            let _ = send.write_all(&error_response(&refusal)).await;
            let _ = send.finish();
            return;
        }
    };
    let ctx = RequestCtx {
        events: EventSenderWithActor::new(state.event_tx.clone(), actor),
        connection: conn.stable_id(),
    };

    // spec: MSHM
    let response = match maybe_method.as_deref() {
        Some(method) if method.starts_with("/mesh/") => {
            let params = request.get_mut("params").map(serde_json::Value::take);
            dispatch_mesh(&state, method, params.unwrap_or_default(), &ctx).await
        }
        _ => tokio::task::block_in_place(|| dispatch(&state, &buf, &ctx)),
    };
    // spec: STS#web-interface-listeners
    // A request still running when its connection closed may have reported
    // after the close was handled, which would leave the report held for a
    // connection that is gone.
    if conn.close_reason().is_some() {
        state.web_listeners.close(ctx.connection);
    }
    if let Err(e) = send.write_all(&response).await {
        tracing::warn!("stream write error: {e}");
    }
    let _ = send.finish();
}

/// Reads bytes from `recv` until a `\n` is found or `max_len` is reached.
///
/// Returns `(line_including_newline, leftover_bytes_after_newline)`.
/// On stream close before any data, returns `([], [])`.
async fn read_json_line(
    recv: &mut noq::RecvStream,
    max_len: usize,
) -> Result<(Vec<u8>, Vec<u8>), noq::ReadError> {
    let mut buf = vec![0u8; max_len.min(65536)];
    let mut total = 0usize;
    loop {
        let chunk_size = (max_len - total).min(1024);
        if chunk_size == 0 {
            break;
        }
        match recv.read(&mut buf[total..total + chunk_size]).await? {
            Some(0) | None => break,
            Some(n) => {
                total += n;
                if let Some(pos) = buf[..total].iter().position(|&b| b == b'\n') {
                    let line = buf[..=pos].to_vec();
                    let leftover = buf[pos + 1..total].to_vec();
                    return Ok((line, leftover));
                }
            }
        }
    }
    Ok((buf[..total].to_vec(), Vec::new()))
}

/// Reads what is left of a stream an earlier read has already taken from,
/// which is nothing when that read reached the stream's end.
///
/// noq 1.7.0's own `read_to_end` fails with `ClosedStream` in that last case,
/// which a request that arrives whole in one packet always is. Fixed upstream
/// after 1.7.0 (<https://github.com/n0-computer/noq/pull/948>), and this can
/// give way to it once a release carries the fix.
async fn read_rest(
    recv: &mut noq::RecvStream,
    max_len: usize,
) -> Result<Vec<u8>, noq::ReadToEndError> {
    let mut rest = Vec::new();
    while let Some(chunk) = recv.read_chunk(usize::MAX).await? {
        if chunk.len() > max_len - rest.len() {
            return Err(noq::ReadToEndError::TooLong);
        }
        rest.extend_from_slice(&chunk);
    }
    Ok(rest)
}

// spec: WIRE#subscription-requests
// spec: EVT#ordering
async fn event_stream_task(state: Arc<OiState>, mut send: noq::SendStream, rx: EventReceiver) {
    // spec: SEC#responses-and-events
    let mut sensitive = super::redaction::SensitiveByApp::new(&state);
    pump_events(&mut send, rx, |event| {
        tokio::task::block_in_place(|| {
            super::redaction::withhold_event(&mut sensitive, &state, event)
        })
    })
    .await;
    let _ = send.finish();
}

/// Write events from `rx` to `send` as newline-delimited JSON until the bus
/// closes or the write fails, each as `withhold` gives it. An event
/// `withhold` gives nothing for is not sent, and a gap marker stands in for
/// it.
async fn pump_events(
    send: &mut (impl tokio::io::AsyncWrite + Unpin),
    mut rx: EventReceiver,
    mut withhold: impl FnMut(&PublishedEvent) -> Option<serde_json::Value>,
) {
    use tokio::io::AsyncWriteExt as _;

    loop {
        let sent = match rx.recv_published().await {
            Ok(event) => withhold(&event).map_or_else(
                // spec: EVT#gaps
                || serde_json::to_vec(&OiEvent::events_dropped(None)),
                |value| serde_json::to_vec(&value),
            ),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!("event subscriber lagged, dropped {n} events");
                // spec: EVT#gaps
                serde_json::to_vec(&OiEvent::events_dropped(Some(n)))
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        };
        let mut bytes = match sent {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("event serialisation error: {e}");
                continue;
            }
        };
        bytes.push(b'\n');
        if let Err(e) = send.write_all(&bytes).await {
            tracing::debug!("event stream closed: {e}");
            break;
        }
    }
}

#[cfg(test)]
mod event_stream_tests {
    use super::*;

    // spec: EVT#gaps
    #[tokio::test]
    async fn lagged_subscriber_receives_gap_marker() {
        let tx = seedling_protocol::events::event_channel(2, 0);
        let rx = tx.subscribe();
        for i in 0..5 {
            tx.server_busy(&format!("busy-{i}"));
        }
        drop(tx);

        let mut out = Vec::new();
        pump_events(&mut out, rx, |event| serde_json::to_value(event).ok()).await;
        let lines: Vec<serde_json::Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], "EventsDropped");
        assert_eq!(lines[0]["skipped"], 3);
        assert_eq!(lines[0].get("event_id"), None);
        assert_eq!(lines[1]["reason"], "busy-3");
        assert!(lines[1]["event_id"].as_u64() < lines[2]["event_id"].as_u64());
        assert_eq!(lines[2]["reason"], "busy-4");
    }

    // spec: SEC#responses-and-events
    #[test]
    fn an_event_is_masked_against_its_apps_sensitive_values() {
        let oi = crate::oi::test_support::TestOi::new();
        oi.call(
            "/apps/create",
            serde_json::json!({
                "app": "demo",
                "script": r#"
                    app.param("db-password").kind("password").required(false);
                    app.deployment("web").image("docker.io/library/nginx:1.29");
                "#,
            }),
        )
        .unwrap();
        oi.call(
            "/apps/params/set",
            serde_json::json!({ "app": "demo", "params": { "db-password": "Kaka-Lagoon-19" } }),
        )
        .unwrap();
        let tx = seedling_protocol::events::new_event_channel();
        let rx = tx.subscribe();
        tx.fault_filed(
            "f1",
            &"demo".parse().unwrap(),
            None,
            None,
            None,
            "operation_failed",
            "cannot reach postgres://app:Kaka-Lagoon-19@db",
        );
        drop(tx);

        let state = std::sync::Arc::clone(&oi.state);
        let out = oi.block_on(async move {
            let mut out = Vec::new();
            let mut sensitive = crate::oi::redaction::SensitiveByApp::new(&state);
            pump_events(&mut out, rx, |event| {
                tokio::task::block_in_place(|| {
                    crate::oi::redaction::withhold_event(&mut sensitive, &state, event)
                })
            })
            .await;
            out
        });
        let line: serde_json::Value =
            serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
        assert_eq!(
            line["description"],
            "cannot reach postgres://app:<redacted>@db"
        );
        assert_eq!(line["app"], "demo");
    }
}

#[cfg(test)]
mod connection_tests {
    //! What a real connection carries, and what ends it.
    //!
    //! The stream limit and revocation are properties of a connection the
    //! handshake already let through, so neither can be exercised without a
    //! connection actually existing.

    use std::{net::SocketAddr, sync::Arc, time::Duration};

    use noq::Endpoint;
    use seedling_protocol::{
        actor::Actor,
        client::{ClientAuth, OiClient},
        keys::{ClientIdentity, IdentityKey},
    };
    use serde_json::json;

    use super::{
        DEFAULT_MAX_STREAMS, MAX_REQUEST_SIZE, build_tls_config, handle_connection, read_json_line,
        read_rest,
    };
    use crate::oi::{
        state::OiState,
        test_support::{TestOi, loopback},
    };

    /// Run the real connection handler against a real endpoint.
    fn spawn_server(state: Arc<OiState>) -> SocketAddr {
        spawn_server_with_streams(state, DEFAULT_MAX_STREAMS)
    }

    fn spawn_server_with_streams(state: Arc<OiState>, max_streams: usize) -> SocketAddr {
        let key = IdentityKey::generate().expect("generate server key");
        let tls = build_tls_config(&key, Arc::clone(&state.trusted_keys));
        let quic = noq::crypto::rustls::QuicServerConfig::try_from(tls).expect("quic config");
        let endpoint = Endpoint::server(
            noq::ServerConfig::with_crypto(Arc::new(quic)),
            "127.0.0.1:0".parse().unwrap(),
        )
        .expect("endpoint");
        let addr = endpoint.local_addr().expect("local addr");

        tokio::spawn(async move {
            let semaphore = Arc::new(tokio::sync::Semaphore::new(max_streams));
            while let Some(incoming) = endpoint.accept().await {
                let state = Arc::clone(&state);
                let semaphore = Arc::clone(&semaphore);
                tokio::spawn(async move {
                    let peer = incoming.remote_address();
                    if let Ok(conn) = incoming.await {
                        handle_connection(conn, peer, state, semaphore).await;
                    }
                });
            }
        });
        addr
    }

    /// Send `request` raw on a fresh control stream and return the response.
    async fn raw_request(client: &OiClient, request: &[u8]) -> serde_json::Value {
        let (mut send, mut recv) = client.open_bi().await.expect("open stream");
        send.write_all(request).await.expect("write");
        let _ = send.finish();
        let response = recv.read_to_end(1 << 20).await.expect("read response");
        serde_json::from_slice(&response).expect("a JSON response")
    }

    // spec: TRN#key-exchange
    #[test]
    fn an_operator_connection_uses_the_post_quantum_key_exchange() {
        let oi = TestOi::new();
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let handshake = client
                .connection()
                .handshake_data()
                .expect("the handshake is complete")
                .downcast::<noq::crypto::rustls::HandshakeData>()
                .expect("a rustls handshake");
            assert_eq!(
                handshake.negotiated_key_exchange_group,
                Some(rustls::NamedGroup::X25519MLKEM768)
            );
        });
    }

    // spec: WIRE#control-requests
    #[tokio::test]
    async fn a_request_that_arrives_whole_has_nothing_left_after_its_line() {
        let link = loopback().await;
        for request in [&b"{}\n"[..], b"{}"] {
            let (mut send, _recv) = link.client.open_bi().await.expect("open stream");
            send.write_all(request).await.expect("write");
            send.finish().expect("finish");
            // Resolves once the server's end has acknowledged everything, so
            // the read below finds the line and the stream's end together.
            send.stopped().await.expect("acknowledged");

            let (_send, mut recv) = link.server.accept_bi().await.expect("accept");
            let (line, _) = read_json_line(&mut recv, 1024).await.expect("opening line");
            assert_eq!(line, request);
            assert_eq!(read_rest(&mut recv, 1024).await.expect("rest"), b"");
        }
    }

    // spec: WIRE#actor-attribution
    // spec: WIRE#control-requests
    #[test]
    fn a_malformed_actor_or_an_oversized_request_is_requirements_invalid() {
        let oi = TestOi::new();
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            for actor in [json!("someone"), json!({ "kind": 7 }), json!(null)] {
                let request =
                    json!({ "method": "/server/ping", "actor": actor, "params": {} }).to_string();
                let response = raw_request(&client, format!("{request}\n").as_bytes()).await;
                assert_eq!(
                    response["error"]["code"], "requirements_invalid",
                    "{actor}: {response}"
                );
            }

            let padding = "x".repeat(MAX_REQUEST_SIZE);
            let request = json!({ "method": "/server/ping", "params": { "pad": padding } });
            let response = raw_request(&client, request.to_string().as_bytes()).await;
            assert_eq!(
                response["error"]["code"], "requirements_invalid",
                "{response}"
            );

            let ok = raw_request(&client, b"{\"method\":\"/server/ping\"}\n").await;
            assert!(ok.get("result").is_some(), "{ok}");
        });
    }

    // spec: WIRE#stream-limit
    // spec: FWD#tcp-tunnelling
    #[test]
    fn at_the_stream_limit_a_forward_stream_is_reset_and_a_request_is_busy() {
        let oi = TestOi::new();
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server_with_streams(Arc::clone(&oi.state), 0);
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let busy = raw_request(&client, b"{\"method\":\"/server/ping\"}\n").await;
            assert_eq!(busy["error"]["code"], "server_busy", "{busy}");

            let (mut send, mut recv) = client.open_bi().await.expect("open stream");
            send.write_all(b"{\"forward\":\"00000000-0000-0000-0000-000000000000\"}\n")
                .await
                .expect("write the opening line");
            match recv.read_to_end(1 << 16).await {
                Err(noq::ReadToEndError::Read(noq::ReadError::Reset(code))) => {
                    assert_eq!(code, noq::VarInt::from_u32(0));
                }
                other => panic!("a forward data stream is reset, not answered: {other:?}"),
            }
        });
    }

    // spec: SHL#volume-shells
    #[test]
    fn a_volume_shells_started_event_names_the_volumes_it_is_registered_under() {
        use seedling_protocol::events::OiEvent;

        let oi = TestOi::new();
        for name in ["data", "logs"] {
            oi.call(
                "/volumes/site/create",
                json!({ "name": name, "kind": "managed" }),
            )
            .unwrap();
        }
        oi.block_on(async {
            oi.state
                .container_runtime
                .pull_image(crate::oi::shells::VOLUME_SHELL_IMAGE)
                .await
                .unwrap();
            let mut events = oi.state.event_tx.subscribe();

            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, _recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/volumes/shell",
                "params": {
                    "volumes": [
                        { "kind": "site", "name": "data" },
                        { "kind": "site", "name": "logs" },
                    ],
                    "rows": 24,
                    "cols": 80,
                },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");

            let started = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(OiEvent::ShellStarted { app, name, .. }) = events.recv().await {
                        break (app.to_string(), name.to_string());
                    }
                }
            })
            .await
            .expect("a ShellStarted event");
            assert_eq!(started, ("_volumes".to_owned(), "data, logs".to_owned()));
        });
    }

    // spec: SHL#volume-shells
    #[test]
    fn volume_shell_mounts_whose_display_names_clash_are_refused() {
        let oi = TestOi::new();
        for name in ["data", "logs"] {
            oi.call(
                "/volumes/site/create",
                json!({ "name": name, "kind": "managed" }),
            )
            .unwrap();
        }
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, mut recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/volumes/shell",
                "params": {
                    "volumes": [
                        { "kind": "site", "name": "data" },
                        { "kind": "site", "name": "logs" },
                        { "kind": "site", "name": "data" },
                    ],
                    "rows": 24,
                    "cols": 80,
                },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");
            let response = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(1 << 16))
                .await
                .expect("a response")
                .expect("read the response");
            let response: serde_json::Value =
                serde_json::from_slice(&response).expect("a JSON response");
            assert_eq!(
                response["error"]["code"], "requirements_invalid",
                "{response}"
            );
        });
    }

    // spec: SHL#volume-shells
    // spec: ACTU#volume-mounts
    #[test]
    fn a_volume_shell_refuses_a_volume_on_an_unmappable_filesystem() {
        let oi = TestOi::new();
        let dir = tempfile::tempdir().unwrap();
        oi.seed_unmappable_site_volume(dir.path(), "share");
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, mut recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/volumes/shell",
                "params": {
                    "volumes": [{ "kind": "site", "name": "share" }],
                    "rows": 24,
                    "cols": 80,
                },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");
            let response = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(1 << 16))
                .await
                .expect("a response")
                .expect("read the response");
            let response: serde_json::Value =
                serde_json::from_slice(&response).expect("a JSON response");
            assert_eq!(
                response["error"]["code"], "requirements_invalid",
                "{response}"
            );
            assert!(
                response["error"]["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("nfs4")),
                "{response}"
            );
        });
    }

    // spec: ACTU#volume-mounts
    // spec: SHL#session-startup
    #[test]
    fn an_app_shell_refuses_a_volume_on_an_unmappable_filesystem() {
        use seedling_protocol::events::OiEvent;

        use crate::system::{
            System,
            backends::Backends,
            stub::{StubContainerRuntime, StubNetworkProxy, StubProcessManager},
        };

        let dir = tempfile::tempdir().unwrap();
        let container = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let process = Arc::new(StubProcessManager::new(Arc::clone(&container)));
        let system = System::for_tests(
            Backends::working(Arc::clone(&container) as _, process),
            Arc::new(StubNetworkProxy),
            dir.path(),
        );
        let oi = TestOi::with_driver(Arc::new(system));
        oi.seed_unmappable_site_volume(dir.path(), "share");
        oi.call(
            "/apps/create",
            json!({ "app": "demo", "script": r#"
                let share = app.external_volume("share");
                let tools = app.job("tools")
                    .image("docker.io/library/busybox:1.37")
                    .command("sh")
                    .mount("/share", share);
                app.on_shell("tools", |rt, shell, p| { shell.attach(tools); });
            "# }),
        )
        .unwrap();
        oi.call(
            "/volumes/external/map",
            json!({
                "app": "demo",
                "external_name": "share",
                "target": { "kind": "site", "name": "share" },
            }),
        )
        .unwrap();
        oi.install("demo");
        let reason = oi.block_on(async {
            oi.state
                .container_runtime
                .pull_image("docker.io/library/busybox:1.37")
                .await
                .unwrap();
            let mut events = oi.state.event_tx.subscribe();
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, _recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/shells/start",
                "params": { "app": "demo", "name": "tools", "rows": 24, "cols": 80 },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");
            let exit_code = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(OiEvent::ShellExited { exit_code, .. }) = events.recv().await {
                        break exit_code;
                    }
                }
            })
            .await
            .expect("a ShellExited event");
            assert_eq!(exit_code, -1);
            crate::oi::test_support::shell_stderr(&client).await
        });
        assert!(reason.contains("nfs4"), "{reason}");
        assert_eq!(container.exec_attempts(), 0);
    }

    // spec: ACTU#user-namespace-facilities
    // spec: SHL#volume-shells
    #[test]
    fn a_volume_shell_refuses_to_start_while_a_user_namespace_facility_is_missing() {
        use crate::system::{
            System,
            backends::Backends,
            stub::{StubContainerRuntime, StubNetworkProxy, StubProcessManager, StubUserDatabase},
        };

        let dir = tempfile::tempdir().unwrap();
        let container = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let process = Arc::new(StubProcessManager::new(Arc::clone(&container)));
        let users = Arc::new(StubUserDatabase::default());
        users.set_unconsulted(true);
        let mut system = System::for_tests(
            Backends::working(Arc::clone(&container) as _, process),
            Arc::new(StubNetworkProxy),
            dir.path(),
        );
        system.users = Arc::clone(&users) as _;
        let oi = TestOi::with_driver(Arc::new(system));
        oi.call(
            "/volumes/site/create",
            json!({ "name": "data", "kind": "managed" }),
        )
        .unwrap();
        oi.block_on(async {
            oi.state
                .container_runtime
                .pull_image(crate::oi::shells::VOLUME_SHELL_IMAGE)
                .await
                .unwrap();
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, mut recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/volumes/shell",
                "params": {
                    "volumes": [{ "kind": "site", "name": "data" }],
                    "rows": 24,
                    "cols": 80,
                },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");
            let response = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(1 << 16))
                .await
                .expect("a response")
                .expect("read the response");
            let response: serde_json::Value =
                serde_json::from_slice(&response).expect("a JSON response");
            assert_eq!(response["error"]["code"], "internal", "{response}");
            assert!(
                response["error"]["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("user database")),
                "{response}"
            );
        });
        assert_eq!(container.exec_attempts(), 0);
    }

    // spec: ACTU#user-namespaces
    // spec: SHL#volume-shells
    #[test]
    fn a_volume_shell_is_registered_before_its_range_is_published() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use seedling_protocol::events::OiEvent;

        use crate::system::{
            System,
            backends::Backends,
            stub::{StubContainerRuntime, StubNetworkProxy, StubProcessManager, StubUserDatabase},
        };

        let dir = tempfile::tempdir().unwrap();
        let container = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let process = Arc::new(StubProcessManager::new(Arc::clone(&container)));
        let users = Arc::new(StubUserDatabase::default());
        let mut system = System::for_tests(
            Backends::working(Arc::clone(&container) as _, process),
            Arc::new(StubNetworkProxy),
            dir.path(),
        );
        system.users = Arc::clone(&users) as _;
        let oi = TestOi::with_driver(Arc::new(system));
        let published = Arc::new(AtomicBool::new(false));
        let unregistered = Arc::new(AtomicBool::new(false));
        users.on_publish({
            let shells = Arc::clone(&oi.state.shells);
            let published = Arc::clone(&published);
            let unregistered = Arc::clone(&unregistered);
            move |_| {
                published.store(true, Ordering::SeqCst);
                if shells.list(Some("_volumes")).is_empty() {
                    unregistered.store(true, Ordering::SeqCst);
                }
            }
        });
        oi.call(
            "/volumes/site/create",
            json!({ "name": "data", "kind": "managed" }),
        )
        .unwrap();
        oi.block_on(async {
            oi.state
                .container_runtime
                .pull_image(crate::oi::shells::VOLUME_SHELL_IMAGE)
                .await
                .unwrap();
            let mut events = oi.state.event_tx.subscribe();
            let identity = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(identity.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));
            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");

            let (mut send, _recv) = client.open_bi().await.expect("a stream");
            let mut line = serde_json::to_vec(&json!({
                "method": "/volumes/shell",
                "params": {
                    "volumes": [{ "kind": "site", "name": "data" }],
                    "rows": 24,
                    "cols": 80,
                },
            }))
            .unwrap();
            line.push(b'\n');
            send.write_all(&line).await.expect("the request is sent");
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(OiEvent::ShellStarted { .. }) = events.recv().await {
                        break;
                    }
                }
            })
            .await
            .expect("a ShellStarted event");
        });
        assert!(published.load(Ordering::SeqCst), "the range is published");
        assert!(
            !unregistered.load(Ordering::SeqCst),
            "the session is registered before its range is published"
        );
    }

    /// Wait for `conn` to close, or give up: the handler notices the key
    /// went on its own schedule, not the test's.
    async fn await_closed(client: &OiClient) -> bool {
        tokio::time::timeout(Duration::from_secs(5), client.connection().closed())
            .await
            .is_ok()
    }

    // spec: KEY#revoking-a-key
    // spec: TRN#client-authentication
    #[test]
    fn revoking_a_key_closes_the_connection_it_authenticated() {
        let oi = TestOi::new();
        oi.block_on(async {
            let identity = ClientIdentity::ephemeral();
            let trusted = Arc::clone(&oi.state.trusted_keys);
            oi.state.db.call({
                let fingerprint = identity.fingerprint.clone();
                let trusted = Arc::clone(&trusted);
                move |db| {
                    crate::oi::auth::authorize_key(db, &trusted, &fingerprint, "laptop")
                        .expect("authorise the key")
                }
            });
            let addr = spawn_server(Arc::clone(&oi.state));

            let client = OiClient::connect(addr, ClientAuth::TrustAny, &identity, Actor::default())
                .await
                .expect("connect");
            client
                .request("/server/ping", json!({}))
                .await
                .expect("the connection is usable while the key is authorised");

            oi.state.db.call({
                let fingerprint = identity.fingerprint.clone();
                move |db| {
                    assert!(
                        crate::oi::auth::revoke_key(db, &trusted, &fingerprint)
                            .expect("revoke the key"),
                        "the key was there to revoke"
                    );
                }
            });

            assert!(
                await_closed(&client).await,
                "a revoked key must not keep the connection it opened"
            );
            assert!(
                client.request("/status", json!({})).await.is_err(),
                "and nothing more can be asked over it"
            );
        });
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn a_web_interfaces_listeners_are_held_while_its_connection_is_open() {
        let oi = TestOi::new();
        oi.block_on(async {
            let addr = spawn_server(Arc::clone(&oi.state));
            let web = |id: &str| Actor {
                kind: Some("web".to_owned()),
                id: Some(id.to_owned()),
                display: None,
                session: None,
            };
            let connect = async |actor: Actor| {
                let identity = ClientIdentity::ephemeral();
                oi.state.trusted_keys.insert(identity.fingerprint.clone());
                OiClient::connect(addr, ClientAuth::TrustAny, &identity, actor)
                    .await
                    .expect("connect")
            };

            let listening_on = |addresses: [&str; 1]| {
                json!({
                    "addresses": addresses,
                    "version": "0.26.0",
                    "started_at": "2026-12-01T00:00:00Z",
                })
            };
            let first = connect(web("first")).await;
            let second = connect(web("second")).await;
            first
                .request("/server/web-listeners", listening_on(["127.0.0.1:7894"]))
                .await
                .expect("a web interface may report");
            second
                .request("/server/web-listeners", listening_on(["127.0.0.1:9000"]))
                .await
                .expect("a web interface may report");
            assert_eq!(oi.state.web_listeners.addresses().len(), 2);

            first.connection().close(0u32.into(), b"done");
            let dropped = tokio::time::timeout(Duration::from_secs(5), async {
                while oi.state.web_listeners.addresses().len() != 1 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            assert!(dropped.is_ok(), "a closed connection kept its report");
            assert_eq!(
                oi.state.web_listeners.addresses(),
                ["127.0.0.1:9000".parse().unwrap()].into()
            );

            let ctl = connect(Actor {
                kind: Some("ctl".to_owned()),
                ..Actor::default()
            })
            .await;
            let refused = ctl
                .request("/server/web-listeners", listening_on(["127.0.0.1:1"]))
                .await;
            assert!(
                refused.is_err(),
                "a client that is not a web interface reported"
            );
            assert_eq!(oi.state.web_listeners.addresses().len(), 1);
        });
    }

    // spec: KEY#revoking-a-key
    #[test]
    fn revoking_one_key_leaves_another_clients_connection_alone() {
        let oi = TestOi::new();
        oi.block_on(async {
            let staying = ClientIdentity::ephemeral();
            let going = ClientIdentity::ephemeral();
            oi.state.trusted_keys.insert(staying.fingerprint.clone());
            oi.state.trusted_keys.insert(going.fingerprint.clone());
            let addr = spawn_server(Arc::clone(&oi.state));

            let client = OiClient::connect(addr, ClientAuth::TrustAny, &staying, Actor::default())
                .await
                .expect("connect");

            assert!(oi.state.trusted_keys.remove(&going.fingerprint));

            assert!(
                !await_closed(&client).await,
                "revoking a key is not a reason to drop everyone else"
            );
        });
    }
}

#[cfg(test)]
mod auth_tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use noq::Endpoint;
    use rustls::{
        ClientConnection, DigitallySignedStruct, NamedGroup, ServerConnection, SignatureScheme,
        client::{
            AlwaysResolvesClientRawPublicKeys,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs::kx_group},
    };
    use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
    use seedling_protocol::{
        OI_ALPN,
        actor::Actor,
        client::{ClientAuth, OiClient},
        keys::{ClientIdentity, IdentityKey},
        tls,
    };

    use super::{Arc, build_tls_config, publish_fingerprint};
    use crate::oi::auth::{TrustedKeys, new_trusted_keys};

    // spec: TRN#server-identity
    // The published file must carry exactly the fingerprint clients pin, so a
    // reader that trims whitespace recovers the fingerprint verbatim.
    #[test]
    fn publishes_fingerprint_to_data_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fingerprint = "0123456789abcdef";
        publish_fingerprint(dir.path(), fingerprint).expect("write fingerprint");

        let contents =
            std::fs::read_to_string(dir.path().join("oi.fingerprint")).expect("read back");
        assert!(
            contents.ends_with('\n'),
            "file should be newline-terminated"
        );
        assert_eq!(contents.trim(), fingerprint);
    }

    /// Stand up a real OI QUIC endpoint using the production TLS wiring
    /// ([`build_tls_config`]) and accept connections, holding any that
    /// complete the handshake. Returns the bound address.
    fn spawn_oi_server(key: &IdentityKey, trusted: TrustedKeys) -> SocketAddr {
        let tls = build_tls_config(key, trusted);
        let quic = noq::crypto::rustls::QuicServerConfig::try_from(tls).expect("quic config");
        let server_config = noq::ServerConfig::with_crypto(Arc::new(quic));
        let endpoint =
            Endpoint::server(server_config, "127.0.0.1:0".parse().unwrap()).expect("endpoint");
        let addr = endpoint.local_addr().expect("local addr");
        tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                tokio::spawn(async move {
                    // The handshake includes mTLS client-cert verification; an
                    // untrusted peer fails here and never yields a connection.
                    if let Ok(conn) = incoming.await {
                        let _ = conn.closed().await;
                    }
                });
            }
        });
        addr
    }

    /// Connect with `identity` and report whether the peer ends up with a
    /// usable connection. In QUIC/TLS 1.3 the client completes the handshake
    /// optimistically before the server verifies its certificate, so a
    /// rejected peer's `connect` may still return `Ok`; the rejection then
    /// surfaces as the server closing the connection. We treat "still open
    /// after a short grace period" as admitted, and "connect failed or
    /// connection closed by the server" as rejected.
    async fn connection_admitted(
        addr: SocketAddr,
        server: ClientAuth,
        identity: &ClientIdentity,
    ) -> bool {
        match OiClient::connect(addr, server, identity, Actor::default()).await {
            Err(_) => false,
            Ok(client) => {
                let closed = client.connection().closed();
                // If the server accepted us it holds the connection open and
                // this times out; if it rejected us the close arrives promptly.
                tokio::time::timeout(Duration::from_secs(2), closed)
                    .await
                    .is_err()
            }
        }
    }

    // spec: TRN#client-authentication
    // A hostile client presenting a key the daemon does not trust must not
    // obtain a usable connection, while a trusted key is admitted.
    #[tokio::test]
    async fn rejects_untrusted_client_key_and_admits_trusted() {
        let authorized = ClientIdentity::ephemeral();
        let stranger = ClientIdentity::ephemeral();

        let trusted = new_trusted_keys();
        trusted.insert(authorized.fingerprint.clone());

        let addr = spawn_oi_server(&IdentityKey::generate().expect("server key"), trusted);

        assert!(
            connection_admitted(addr, ClientAuth::TrustAny, &authorized).await,
            "trusted client should obtain an open connection"
        );
        assert!(
            !connection_admitted(addr, ClientAuth::TrustAny, &stranger).await,
            "untrusted client must be rejected at the auth boundary"
        );
    }

    fn ed25519_key() -> IdentityKey {
        let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).expect("generate Ed25519");
        IdentityKey::from_pkcs8_der(pair.serialized_der()).expect("Ed25519 identity key")
    }

    // spec: TRN#server-identity
    // spec: TRN#client-authentication
    // Keys of both kinds stay in use side by side, so a P-384 client must reach
    // an Ed25519 server and an Ed25519 client a P-384 server, with the client
    // pinning the server and the server checking the client.
    #[tokio::test]
    async fn ed25519_and_p384_keys_handshake_with_each_other() {
        let p384 = || IdentityKey::generate().expect("generate P-384");
        for (server_key, client) in [
            (ed25519_key(), ClientIdentity::from(p384())),
            (p384(), ClientIdentity::from(ed25519_key())),
        ] {
            let pairing = format!(
                "{:?} server, {:?} client",
                server_key.algorithm(),
                client.algorithm()
            );
            assert_ne!(server_key.algorithm(), client.algorithm(), "{pairing}");

            let trusted = new_trusted_keys();
            trusted.insert(client.fingerprint.clone());
            let addr = spawn_oi_server(&server_key, trusted);
            let pin = ClientAuth::Fingerprint(server_key.fingerprint().to_owned());

            assert!(
                connection_admitted(addr, pin, &client).await,
                "{pairing}: the handshake should complete"
            );
        }
    }

    /// A client configuration offering `groups`, in that order.
    fn client_offering(
        identity: &ClientIdentity,
        groups: &[&'static dyn SupportedKxGroup],
    ) -> rustls::ClientConfig {
        #[derive(Debug)]
        struct AcceptAnyServerKey;

        impl ServerCertVerifier for AcceptAnyServerKey {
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
                tls::verify_tls13_raw_key_signature(message, cert, dss)
            }

            fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
                tls::signature_schemes()
            }

            fn requires_raw_public_keys(&self) -> bool {
                true
            }
        }

        let provider = CryptoProvider {
            kx_groups: groups.to_vec(),
            ..CryptoProvider::clone(&tls::provider())
        };
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("the provider supports TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyServerKey))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                identity.to_certified_key(),
            )));
        config.alpn_protocols = vec![OI_ALPN.to_vec()];
        config
    }

    /// Complete a handshake in memory and return the group both ends used.
    fn negotiate(server: rustls::ServerConfig, client: rustls::ClientConfig) -> NamedGroup {
        let mut server = ServerConnection::new(Arc::new(server)).expect("server connection");
        let mut client =
            ClientConnection::new(Arc::new(client), "seedling".try_into().expect("a DNS name"))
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
        let group = client.negotiated_key_exchange_group().expect("a group");
        assert_eq!(
            server
                .negotiated_key_exchange_group()
                .expect("a group")
                .name(),
            group.name()
        );
        group.name()
    }

    // spec: TRN#key-exchange
    #[test]
    fn the_server_uses_the_hybrid_group_wherever_the_client_lists_it() {
        let identity = ClientIdentity::ephemeral();
        let trusted = new_trusted_keys();
        trusted.insert(identity.fingerprint.clone());
        let key = IdentityKey::generate().expect("server key");

        let hybrid = kx_group::X25519MLKEM768;
        let classical = kx_group::X25519;
        for (offered, expected) in [
            (vec![hybrid, classical], NamedGroup::X25519MLKEM768),
            (vec![hybrid], NamedGroup::X25519MLKEM768),
            (vec![classical, hybrid], NamedGroup::X25519MLKEM768),
            // What every release before X25519MLKEM768 support offers.
            (
                vec![classical, kx_group::SECP256R1, kx_group::SECP384R1],
                NamedGroup::X25519,
            ),
            (vec![kx_group::SECP384R1, classical], NamedGroup::X25519),
            // One the server does not support, listed first.
            (
                vec![kx_group::MLKEM1024, hybrid],
                NamedGroup::X25519MLKEM768,
            ),
        ] {
            let names: Vec<_> = offered.iter().map(|group| group.name()).collect();
            assert_eq!(
                negotiate(
                    build_tls_config(&key, Arc::clone(&trusted)),
                    client_offering(&identity, &offered),
                ),
                expected,
                "client offering {names:?}"
            );
        }
    }
}
