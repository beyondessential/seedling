use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::Instant,
};

use jiff::Timestamp;
use seedling_protocol::{
    actor::Actor,
    client::{ClientAuth, ClientError, OiClient},
    infra::WebListenersParams,
    keys::ClientIdentity,
};
use serde_json::json;
use tokio::sync::{Mutex, oneshot};

/// Routes incoming daemon uni streams to registered handlers by QUIC stream ID.
///
/// When a shell session opens, the daemon opens server-initiated uni streams
/// (stdout, stderr) whose IDs are announced in the handshake JSON. Callers
/// register those IDs here before the streams arrive; the dispatcher delivers
/// them when they come in, parking unknown IDs briefly until a handler
/// registers.
pub struct UniRouter {
    inner: Mutex<UniRouterInner>,
}

struct UniRouterInner {
    /// Callers waiting for a stream by ID.
    waiting: HashMap<u64, oneshot::Sender<noq::RecvStream>>,
    /// Streams that arrived before their handler registered.
    parked: HashMap<u64, noq::RecvStream>,
    /// The connection has closed, so no further streams will arrive.
    closed: bool,
}

impl UniRouter {
    fn new() -> Self {
        Self {
            inner: Mutex::new(UniRouterInner {
                waiting: HashMap::new(),
                parked: HashMap::new(),
                closed: false,
            }),
        }
    }

    /// Register interest in a uni stream with the given daemon-side QUIC stream ID.
    ///
    /// If the stream already arrived (parked), the returned receiver resolves
    /// immediately. Otherwise it resolves when the dispatcher delivers it, or
    /// fails once the connection has closed, including when it already has.
    pub async fn register(&self, stream_id: u64) -> oneshot::Receiver<noq::RecvStream> {
        let (tx, rx) = oneshot::channel();
        let mut inner = self.inner.lock().await;
        if inner.closed {
            // spec: WEB#shell-relay
            drop(tx);
        } else if let Some(stream) = inner.parked.remove(&stream_id) {
            let _ = tx.send(stream);
        } else {
            inner.waiting.insert(stream_id, tx);
        }
        rx
    }

    async fn deliver(&self, stream_id: u64, stream: noq::RecvStream) {
        let mut inner = self.inner.lock().await;
        if let Some(tx) = inner.waiting.remove(&stream_id) {
            let _ = tx.send(stream);
        } else {
            inner.parked.insert(stream_id, stream);
        }
    }

    /// Fail all outstanding and future registrations (connection closed).
    async fn close(&self) {
        let mut inner = self.inner.lock().await;
        inner.closed = true;
        inner.waiting.clear();
        inner.parked.clear();
    }
}

/// Background task that accepts all incoming daemon uni streams and routes
/// them to registered handlers via the connection's own `UniRouter`.
async fn run_uni_dispatcher(conn: noq::Connection, router: Arc<UniRouter>) {
    loop {
        match conn.accept_uni().await {
            Ok(stream) => {
                let stream_id = stream.id().index();
                router.deliver(stream_id, stream).await;
            }
            Err(e) => {
                tracing::debug!("uni dispatcher: connection closed: {e}");
                router.close().await;
                break;
            }
        }
    }
}

/// One daemon connection and the router for the uni streams it carries.
///
/// QUIC stream IDs are only unique within a connection, so the router lives
/// and dies with its connection.
struct Upstream {
    client: OiClient,
    uni_router: Arc<UniRouter>,
}

impl Upstream {
    fn new(client: OiClient) -> Self {
        let uni_router = Arc::new(UniRouter::new());
        tokio::spawn(run_uni_dispatcher(
            client.connection().clone(),
            Arc::clone(&uni_router),
        ));
        Self { client, uni_router }
    }

    async fn open_bi(&self) -> Result<DaemonBi, ClientError> {
        let (send, recv) = self.client.open_bi().await?;
        Ok(DaemonBi {
            send,
            recv,
            uni_router: Arc::clone(&self.uni_router),
        })
    }
}

/// A bidirectional stream on the shared daemon connection, with the router for
/// uni streams the daemon opens on that same connection.
pub struct DaemonBi {
    pub send: noq::SendStream,
    pub recv: noq::RecvStream,
    pub uni_router: Arc<UniRouter>,
}

/// The most recent reconnect attempt that failed.
struct FailedReconnect {
    /// The connection it was replacing.
    failed: usize,
    finished: Instant,
    error: String,
}

/// What `/server/web-listeners` is asked with: the addresses the HTTP listener
/// binds, each as a string, with this program's version and start time.
// spec: WEB#daemon-connection
fn web_listeners_params(listeners: &[SocketAddr]) -> WebListenersParams {
    WebListenersParams {
        addresses: listeners.iter().map(ToString::to_string).collect(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        started_at: *STARTED_AT,
    }
}

/// When this program started, as nearly as reading it first thing makes it.
pub static STARTED_AT: LazyLock<Timestamp> = LazyLock::new(Timestamp::now);

/// Report the HTTP listener's addresses over `client`.
///
/// A report that fails is logged and nothing more: the connection it was made
/// over is as usable as it was, so it is not a failed connection attempt.
// spec: WEB#daemon-connection
async fn report_listeners(client: &OiClient, listeners: &[SocketAddr]) {
    if let Err(e) = client
        .request(
            "/server/web-listeners",
            json!(web_listeners_params(listeners)),
        )
        .await
    {
        tracing::warn!("cannot report the HTTP listener's addresses to the daemon: {e}");
    }
}

pub struct DaemonConn {
    inner: tokio::sync::Mutex<Upstream>,
    /// Held for the whole of a reconnect, so callers that saw the same
    /// failure share one replacement connection, or one failed attempt.
    reconnecting: Mutex<Option<FailedReconnect>>,
    pub fingerprint: String,
    /// The socket addresses the HTTP listener binds, reported to the daemon on
    /// each connection.
    listeners: Arc<[SocketAddr]>,
    addr: SocketAddr,
    auth: ClientAuth,
    key_path: PathBuf,
}

impl DaemonConn {
    pub async fn connect(
        addr: SocketAddr,
        auth: ClientAuth,
        key_file: &Path,
        listeners: Arc<[SocketAddr]>,
    ) -> Result<Self, ClientError> {
        let (identity, is_new) = ClientIdentity::load_or_generate(key_file)
            .map_err(|e| ClientError::Connect(Box::new(e)))?;

        if is_new {
            tracing::info!(
                path = %key_file.display(),
                fingerprint = %identity.fingerprint,
                "generated new daemon client key — authorise this fingerprint in seedlingd"
            );
        } else {
            tracing::info!(
                fingerprint = %identity.fingerprint,
                "loaded daemon client key"
            );
        }

        let fingerprint = identity.fingerprint.clone();
        let actor = Self::make_actor(&fingerprint);
        let client = OiClient::connect(addr, auth.clone(), &identity, actor).await?;

        Ok(Self {
            inner: tokio::sync::Mutex::new(Upstream::new(client)),
            reconnecting: Mutex::new(None),
            fingerprint,
            listeners,
            addr,
            auth,
            key_path: key_file.to_path_buf(),
        })
    }

    /// Report the HTTP listener's addresses over the connection requests are
    /// made on, once it is known to be usable.
    // spec: WEB#daemon-connection
    pub async fn report_listeners(&self) {
        report_listeners(&self.inner.lock().await.client, &self.listeners).await;
    }

    fn make_actor(fingerprint: &str) -> Actor {
        Actor {
            kind: Some("web".to_owned()),
            id: Some(fingerprint[..8].to_owned()),
            display: Some("seedling-web".to_owned()),
            session: None,
        }
    }

    /// Verify that the connection is actually usable.
    ///
    /// In TLS 1.3, client certificate verification happens after the server
    /// sends its Finished message, so `connect` can return Ok even if the
    /// daemon will reject our key. The rejection only surfaces on the first
    /// stream use. A full round-trip request forces the daemon to process
    /// our certificate before we declare the connection healthy.
    pub async fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        self.inner.lock().await.client.request(method, params).await
    }

    pub async fn probe(&self) -> Result<(), ClientError> {
        match self
            .inner
            .lock()
            .await
            .client
            .request("/server/ping", json!({}))
            .await
        {
            Ok(_) | Err(ClientError::Api { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Open a bidirectional stream on the shared daemon connection.
    ///
    /// The returned router belongs to the connection the stream was opened on:
    /// register any uni stream IDs the daemon announces on this stream there.
    pub async fn open_bi(&self) -> Result<DaemonBi, ClientError> {
        // Drop the guard before the match so that try_reconnect can re-acquire
        // the lock. Holding it through the scrutinee would deadlock.
        let (result, used) = {
            let upstream = self.inner.lock().await;
            (
                upstream.open_bi().await,
                upstream.client.connection().stable_id(),
            )
        };
        match result {
            Ok(bi) => Ok(bi),
            Err(ClientError::Transport(_)) => {
                tracing::warn!("daemon transport error — attempting reconnect");
                self.try_reconnect(used).await?;
                self.inner.lock().await.open_bi().await
            }
            Err(e) => Err(e),
        }
    }

    /// Replace the daemon connection identified by `failed`, unless another
    /// caller has already replaced it, or tried and failed while this one
    /// waited, in which case that attempt's error is returned.
    async fn try_reconnect(&self, failed: usize) -> Result<(), ClientError> {
        let waiting_since = Instant::now();
        let mut last_failure = self.reconnecting.lock().await;
        // spec: WEB#shell-relay
        // Closing a connection that is not the failed one would end the
        // shells already started on it.
        if self.inner.lock().await.client.connection().stable_id() != failed {
            return Ok(());
        }
        if let Some(last) = &*last_failure
            && last.failed == failed
            && last.finished >= waiting_since
        {
            return Err(ClientError::Connect(last.error.clone().into()));
        }

        let result = self.replace_upstream().await;
        if let Err(e) = &result {
            *last_failure = Some(FailedReconnect {
                failed,
                finished: Instant::now(),
                error: e.to_string(),
            });
        }
        result
    }

    async fn replace_upstream(&self) -> Result<(), ClientError> {
        let identity = ClientIdentity::load_or_generate(&self.key_path)
            .map_err(|e| ClientError::Connect(Box::new(e)))?
            .0;
        let actor = Self::make_actor(&self.fingerprint);
        let new_client = OiClient::connect(self.addr, self.auth.clone(), &identity, actor).await?;
        match new_client.request("/server/ping", json!({})).await {
            Ok(_) | Err(ClientError::Api { .. }) => {}
            Err(e) => return Err(e),
        }
        report_listeners(&new_client, &self.listeners).await;

        let old = std::mem::replace(&mut *self.inner.lock().await, Upstream::new(new_client));

        // spec: WEB#shell-relay
        // The old dispatcher holds a handle to its connection, which would keep
        // it open; close it so the dispatcher ends, and release anything still
        // waiting on a stream it can no longer carry.
        old.client
            .connection()
            .close(0u32.into(), b"replaced by reconnect");
        old.uni_router.close().await;
        tracing::info!("daemon reconnected");
        Ok(())
    }

    /// Send a streaming request to the daemon using a fresh, dedicated QUIC
    /// connection and return both the connection handle (to keep it alive) and
    /// the server-initiated unidirectional stream carrying the response payload.
    ///
    /// Using a dedicated connection ensures that dropping the stream (e.g. when
    /// the client disconnects mid-stream) cannot affect the shared connection
    /// used by normal requests.
    pub async fn start_log_stream(
        &self,
        request_bytes: &[u8],
    ) -> Result<(OiClient, noq::RecvStream), ClientError> {
        let client = self.new_events_client().await?;
        // The raw variant, not `open_subscription`: the request the gateway
        // relays already carries the browser session's actor, which must not
        // be replaced by the web service's own.
        let log_recv = client.open_subscription_raw(request_bytes).await?;
        Ok((client, log_recv))
    }

    /// Create a fresh, independent `OiClient` for long-running event subscriptions.
    ///
    /// Event streaming holds a stream open indefinitely, so it must not share
    /// the connection managed by `open_bi`.  Each call opens a new QUIC
    /// connection to the daemon.
    pub async fn new_events_client(&self) -> Result<OiClient, ClientError> {
        let identity = ClientIdentity::load_or_generate(&self.key_path)
            .map_err(|e| ClientError::Connect(Box::new(e)))?
            .0;
        let actor = Self::make_actor(&self.fingerprint);
        let client = OiClient::connect(self.addr, self.auth.clone(), &identity, actor).await?;
        report_listeners(&client, &self.listeners).await;
        Ok(client)
    }

    /// Default path for the web binary's persistent client key.
    // spec: LINUX#per-user-state
    pub fn default_key_path() -> PathBuf {
        dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("seedling")
            .join("web.key")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WEB#daemon-connection
    #[test]
    fn the_report_names_each_listener_address_as_a_string() {
        let listeners: Vec<SocketAddr> = vec![
            "127.0.0.1:7894".parse().unwrap(),
            "[::1]:7894".parse().unwrap(),
        ];
        let report = web_listeners_params(&listeners);
        assert_eq!(report.addresses, ["127.0.0.1:7894", "[::1]:7894"]);
        assert_eq!(report.version, env!("CARGO_PKG_VERSION"));
        assert!(web_listeners_params(&[]).addresses.is_empty());
    }

    // spec: WEB#daemon-connection
    #[test]
    fn every_report_gives_the_same_start_time() {
        let first = web_listeners_params(&[]).started_at;
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert_eq!(web_listeners_params(&[]).started_at, first);
    }

    // spec: WEB#shell-relay
    #[tokio::test]
    async fn registration_after_close_fails_at_once() {
        let router = UniRouter::new();
        let before = router.register(1).await;
        router.close().await;
        let after = router.register(2).await;
        assert!(before.await.is_err());
        assert!(after.await.is_err());
    }
}
