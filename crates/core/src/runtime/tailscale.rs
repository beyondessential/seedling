//! Tailscale discovery provider for site ingresses.
//!
//! Polls the local `tailscaled` Unix-socket API for the host's identity and
//! reconciles a single discovered site ingress against the runtime
//! database. The site ingress's hostname is the host's tailnet DNS name;
//! its `discovered_key` is the stable Tailscale node id, so renames update
//! the row in place and attachments survive them.
//!
//! What it says of the host's addresses is kept too, for the mesh to leave the
//! tailnet out by.
//
// spec: SITE#tailscale-discovery

use std::{path::PathBuf, sync::Arc, time::Duration};

use jiff::Timestamp;
use seedling_protocol::{
    events::{AttachmentTargetRef, EventSender},
    names::SiteIngressName,
};
use serde::Deserialize;
use tokio::{sync::Notify, task::JoinHandle};
use tracing::{debug, info, warn};

use crate::runtime::{
    db::DbHandle,
    site_ingress_attachments::AttachmentTarget,
    site_ingresses::{self, DiscoveryProvider, SiteIngressDef, SiteIngressSource, TlsProvider},
};

pub mod addresses;
mod console;

pub use console::TailscaleConsole;

/// Default Tailscale local API socket path. Operators on non-standard
/// installations can configure this via [`TailscaleConfig::socket_path`].
pub const DEFAULT_SOCKET_PATH: &str = "/var/run/tailscale/tailscaled.sock";

/// Operator-visible name we use for the discovered Tailscale site ingress.
/// Matches the provider name so listings read naturally.
pub(crate) const TAILSCALE_INGRESS_NAME: &str = "tailscale";

/// How often the provider polls tailscaled for the current identity.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// How many consecutive transient API errors are tolerated before the
/// provider files a `tailscale_unreachable` system fault.
const FAULT_AFTER_FAILURES: u32 = 5;

#[derive(Clone)]
pub struct TailscaleConfig {
    pub socket_path: PathBuf,
    pub poll_interval: Duration,
}

impl Default for TailscaleConfig {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from(DEFAULT_SOCKET_PATH),
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }
}

/// Identity material extracted from `/localapi/v0/status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredIdentity {
    /// Tailnet DNS name (e.g. `host.tailnet-name.ts.net`). Trailing dots
    /// are stripped.
    pub hostname: String,
    /// Stable per-node identifier (`Self.ID` from the local API).
    pub node_id: String,
    /// Whether the backend is currently logged in. When false, the
    /// provider marks the existing row stale instead of deleting it.
    pub backend_running: bool,
}

#[derive(Debug, Clone)]
pub enum TailscaleError {
    /// Socket file doesn't exist or refused the connection. Treated as
    /// "Tailscale not installed / not running" — not a fault.
    Unreachable(String),
    /// API returned a non-success HTTP status.
    Api { status: u16, body: String },
    /// Response body couldn't be deserialised.
    Decode(String),
}

impl std::fmt::Display for TailscaleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(s) => write!(f, "tailscaled unreachable: {s}"),
            Self::Api { status, body } => write!(f, "tailscaled API {status}: {body}"),
            Self::Decode(s) => write!(f, "tailscaled response decode failed: {s}"),
        }
    }
}

impl std::error::Error for TailscaleError {}

/// Public-shape of the discovery snapshot the OI handler exposes.
#[derive(Debug, Clone)]
pub struct DiscoveryStatusSnapshot {
    /// Whether the most recent poll was healthy, `None` before the first poll.
    pub healthy: Option<bool>,
    pub last_poll_at: Option<Timestamp>,
    pub identity: Option<DiscoveredIdentity>,
    pub last_error: Option<String>,
}

/// Status surface the OI/CLI can read. Updated by the polling task.
pub struct DiscoveryStatus {
    inner: parking_lot::RwLock<DiscoveryStatusSnapshot>,
}

impl DiscoveryStatus {
    fn new() -> Self {
        Self {
            inner: parking_lot::RwLock::new(DiscoveryStatusSnapshot {
                healthy: None,
                last_poll_at: None,
                identity: None,
                last_error: None,
            }),
        }
    }

    pub fn snapshot(&self) -> DiscoveryStatusSnapshot {
        self.inner.read().clone()
    }

    fn record(&self, snap: DiscoveryStatusSnapshot) {
        *self.inner.write() = snap;
    }
}

pub struct TailscaleProvider {
    db: DbHandle,
    config: TailscaleConfig,
    kick: Notify,
    status: Arc<DiscoveryStatus>,
    /// Where the changes a poll makes to the discovered site ingress are
    /// reported. They carry no actor: they are the provider's own.
    events: EventSender,
}

impl TailscaleProvider {
    pub fn new(db: DbHandle, config: TailscaleConfig, events: EventSender) -> Arc<Self> {
        Arc::new(Self {
            db,
            config,
            kick: Notify::new(),
            status: Arc::new(DiscoveryStatus::new()),
            events,
        })
    }

    pub fn status(&self) -> Arc<DiscoveryStatus> {
        Arc::clone(&self.status)
    }

    /// Force the provider's poll loop to run now instead of waiting for the
    /// next tick. Used by the `/ingresses/site/discovery/refresh` OI route.
    pub fn refresh_now(&self) {
        self.kick.notify_one();
    }

    /// Spawn the provider's background task. Returns a join handle so the
    /// daemon can shut it down cleanly during teardown.
    pub fn spawn(self: Arc<Self>) -> JoinHandle<()> {
        let provider = Arc::clone(&self);
        tokio::spawn(async move {
            provider.run().await;
        })
    }

    async fn run(self: Arc<Self>) {
        let mut consecutive_failures: u32 = 0;
        loop {
            match self.poll_once().await {
                Ok(identity) => {
                    consecutive_failures = 0;
                    self.sync_unreachable_fault(false);
                    self.reconcile_db(identity);
                }
                // spec: FLT#host-faults
                // An unreachable socket is a failed poll like any other, and
                // counts toward the fault; resetting the count on it meant a
                // tailnet that was down never faulted.
                Err(e) => {
                    consecutive_failures += 1;
                    warn!(
                        attempt = consecutive_failures,
                        "tailscale: poll failed: {e}"
                    );
                    self.status.record(DiscoveryStatusSnapshot {
                        healthy: Some(false),
                        last_poll_at: Some(Timestamp::now()),
                        identity: None,
                        last_error: Some(e.to_string()),
                    });
                    if consecutive_failures >= FAULT_AFTER_FAILURES {
                        // Mark any existing discovered row stale so the
                        // reconciler stops emitting routes for it.
                        self.mark_existing_stale(true);
                        // spec: FLT#filing-and-clearing — the fault this threshold
                        // exists for was documented but never actually filed,
                        // so a tailnet that had been unreachable for hours
                        // showed up only as a `warn!` in the log.
                        self.sync_unreachable_fault(true);
                    }
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(self.config.poll_interval) => {}
                _ = self.kick.notified() => {
                    debug!("tailscale: refresh_now triggered");
                }
            }
        }
    }

    /// Converge the `tailscale_unreachable` system fault to whether the
    /// provider currently considers tailscaled unreachable.
    ///
    /// A condition fault: true exactly while the condition holds. Converging
    /// rather than filing-and-hoping means the clear is the sweep, so the
    /// fault cannot outlive the outage — including across a daemon restart,
    /// where the failure counter starts at zero but the fault is in the
    /// database.
    // spec: FLT#filing-and-clearing
    fn sync_unreachable_fault(&self, unreachable: bool) {
        let socket = self.config.socket_path.display().to_string();
        self.db.call(move |db| {
            let system = seedling_protocol::names::AppName::new_unchecked("_system");
            let key = crate::runtime::faults::FaultKey::app_wide(&system, "tailscale_unreachable");
            let mut current = std::collections::BTreeMap::new();
            if unreachable {
                current.insert(
                    key,
                    (
                        crate::runtime::faults::FaultMeta::default(),
                        format!(
                            "tailscaled has been unreachable for {FAULT_AFTER_FAILURES} \
                             consecutive polls via {socket}; the discovered site ingress is \
                             marked stale and its routes are withdrawn"
                        ),
                    ),
                );
            }
            if let Err(e) = crate::runtime::faults::sync_faults(
                db,
                &crate::runtime::faults::FaultScope::AppKind(
                    system.clone(),
                    "tailscale_unreachable".to_owned(),
                ),
                &current,
            ) {
                warn!("tailscale: failed to converge tailscale_unreachable fault: {e}");
            }
        });
    }

    /// Single poll attempt. Returns `Ok(None)` when the backend is reachable
    /// but reports no identity (e.g. backend not yet running, no Self
    /// section), `Ok(Some(identity))` on success, and `Err` on transport /
    /// API errors.
    pub async fn poll_once(&self) -> Result<Option<DiscoveredIdentity>, TailscaleError> {
        let payload: StatusPayload =
            get_json(&self.config.socket_path, "/localapi/v0/status").await?;
        addresses::keep(&self.db, &payload);
        Ok(parse_identity(&payload))
    }

    /// Reconcile the DB to match the latest poll result. `None` means the
    /// API was reachable but reported no identity (e.g. the user hasn't
    /// logged in yet); the existing discovered row is marked stale.
    pub fn reconcile_db(&self, identity: Option<DiscoveredIdentity>) {
        match &identity {
            Some(id) if id.backend_running => {
                let now = Timestamp::now();
                let id_for_db = id.clone();
                let changes = self.db.call(move |db| {
                    upsert_discovered_row(db, &id_for_db, &now).unwrap_or_else(|e| {
                        warn!(error = %e, "tailscale: db upsert failed");
                        Vec::new()
                    })
                });
                for change in &changes {
                    self.report(change);
                }
                self.status.record(DiscoveryStatusSnapshot {
                    healthy: Some(true),
                    last_poll_at: Some(now),
                    identity: Some(id.clone()),
                    last_error: None,
                });
            }
            _ => {
                // Either Self section was absent, or the backend is not
                // running (logged out). Mark stale; don't delete — the
                // operator's attachments survive the outage.
                self.mark_existing_stale(true);
                self.status.record(DiscoveryStatusSnapshot {
                    healthy: Some(false),
                    last_poll_at: Some(Timestamp::now()),
                    identity: identity.clone(),
                    last_error: Some(if identity.is_none() {
                        "no Self identity reported by tailscaled".to_owned()
                    } else {
                        "tailscale backend not running (logged out)".to_owned()
                    }),
                });
            }
        }
    }

    /// Report a change the provider made, as an event with no actor.
    // spec: SITE#site-ingresses
    fn report(&self, change: &Change) {
        match change {
            Change::Created(def) => {
                let (provider, source) = match &def.source {
                    SiteIngressSource::Discovered { provider, .. } => {
                        (Some(provider.as_str()), "discovered")
                    }
                    SiteIngressSource::Manual => (None, "manual"),
                };
                self.events.site_ingress_created(
                    &def.name,
                    &def.hostname,
                    source,
                    provider,
                    def.tls_provider.as_str(),
                    def.description.as_deref(),
                    None,
                );
            }
            Change::Renamed(def) => self.events.site_ingress_updated(
                &def.name,
                &def.hostname,
                def.tls_provider.as_str(),
                def.description.as_deref(),
                None,
            ),
            Change::Deleted { def, attachments } => {
                for att in attachments {
                    let target = match &att.target {
                        AttachmentTarget::Forward { app, service } => {
                            AttachmentTargetRef::Forward { app, service }
                        }
                        AttachmentTarget::Redirect {
                            url,
                            code,
                            preserve_path,
                        } => AttachmentTargetRef::Redirect {
                            url,
                            code: *code,
                            preserve_path: *preserve_path,
                        },
                    };
                    self.events.site_ingress_attachment_removed(
                        &def.name,
                        att.port,
                        att.protocol.as_str(),
                        target,
                        None,
                    );
                }
                self.events
                    .site_ingress_deleted(&def.name, "discovered", None);
            }
        }
    }

    fn mark_existing_stale(&self, stale: bool) {
        self.db.call(move |db| {
            let name = SiteIngressName::new_unchecked(TAILSCALE_INGRESS_NAME);
            // spec: IDN#reserved-names — act on the row this provider owns,
            // not on whatever holds the name. A manual ingress an operator
            // created before the name was reserved was disabled here on the
            // provider's first bad poll, and never re-enabled.
            match site_ingresses::get(db, &name) {
                Ok(Some(def)) if !def.source.is_discovered() => {
                    warn!(
                        "tailscale: a manually-created site ingress holds the name \
                         {TAILSCALE_INGRESS_NAME:?}; leaving it alone"
                    );
                }
                Ok(Some(_)) => {
                    if let Err(e) = site_ingresses::set_stale(db, &name, stale) {
                        warn!(error = %e, "tailscale: failed to update stale flag");
                    }
                }
                Ok(None) => {}
                Err(e) => warn!(error = %e, "tailscale: failed to look up the discovered ingress"),
            }
        });
    }
}

/// Read `path` from the local API at `socket` and decode its JSON body.
async fn get_json<T: serde::de::DeserializeOwned>(
    socket: &std::path::Path,
    path: &str,
) -> Result<T, TailscaleError> {
    let client = build_client(socket)?;
    let raw = match client
        .get(format!("http://local-tailscaled.sock{path}"))
        .header("Sec-Tailscale", "localapi")
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            if let Some(io_err) = io_error(&e)
                && matches!(
                    io_err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                )
            {
                return Err(TailscaleError::Unreachable(io_err.to_string()));
            }
            return Err(TailscaleError::Unreachable(e.to_string()));
        }
    };
    let status = raw.status();
    if !status.is_success() {
        let body = raw.text().await.unwrap_or_default();
        return Err(TailscaleError::Api {
            status: status.as_u16(),
            body,
        });
    }
    raw.json()
        .await
        .map_err(|e| TailscaleError::Decode(e.to_string()))
}

fn build_client(socket: &std::path::Path) -> Result<reqwest::Client, TailscaleError> {
    crate::runtime::local_socket::client_builder(socket)
        .build()
        .map_err(|e| TailscaleError::Unreachable(format!("client build failed: {e}")))
}

fn io_error(err: &reqwest::Error) -> Option<&std::io::Error> {
    use std::error::Error;
    let mut src: Option<&dyn Error> = err.source();
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return Some(io);
        }
        src = s.source();
    }
    None
}

/// Subset of tailscaled's `/localapi/v0/status` we care about. Field names
/// match the wire protocol; everything else is dropped on the floor.
#[derive(Debug, Deserialize)]
struct StatusPayload {
    #[serde(rename = "Self")]
    self_: Option<SelfStatus>,
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    /// Nothing where the status doesn't say, and nothing within that where the
    /// host has none.
    #[serde(rename = "TailscaleIPs", default, deserialize_with = "given")]
    addresses: Option<Option<Vec<String>>>,
}

/// Tell a member that is null from one that isn't there.
fn given<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    from: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(from).map(Some)
}

#[derive(Debug, Deserialize)]
struct SelfStatus {
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
}

fn parse_identity(payload: &StatusPayload) -> Option<DiscoveredIdentity> {
    let self_ = payload.self_.as_ref()?;
    let id = self_.id.as_ref()?.clone();
    let dns_name = self_.dns_name.as_ref()?;
    if id.is_empty() || dns_name.is_empty() {
        return None;
    }
    let backend_running = payload
        .backend_state
        .as_deref()
        .is_some_and(|s| s == "Running");
    Some(DiscoveredIdentity {
        hostname: dns_name.trim_end_matches('.').to_owned(),
        node_id: id,
        backend_running,
    })
}

/// A change to the discovered site ingress, for the provider to report.
enum Change {
    Created(SiteIngressDef),
    /// The hostname changed in place.
    Renamed(SiteIngressDef),
    Deleted {
        def: SiteIngressDef,
        attachments: Vec<crate::runtime::site_ingress_attachments::SiteIngressAttachment>,
    },
}

fn upsert_discovered_row(
    db: &crate::runtime::db::Db,
    identity: &DiscoveredIdentity,
    now: &Timestamp,
) -> rusqlite::Result<Vec<Change>> {
    let mut changes = Vec::new();
    // First, see if there's already a discovered Tailscale row keyed by
    // this node id. If so, update its hostname in place (rename case) and
    // clear the stale flag.
    if let Some(existing) =
        site_ingresses::find_discovered(db, DiscoveryProvider::Tailscale, &identity.node_id)?
    {
        if existing.hostname != identity.hostname {
            site_ingresses::update_hostname_for_discovery(
                db,
                DiscoveryProvider::Tailscale,
                &identity.node_id,
                &identity.hostname,
            )?;
            info!(
                old = %existing.hostname,
                new = %identity.hostname,
                "tailscale: hostname renamed in place"
            );
            let mut renamed = existing.clone();
            renamed.hostname = identity.hostname.clone();
            changes.push(Change::Renamed(renamed));
        }
        if existing.stale {
            site_ingresses::set_stale(db, &existing.name, false)?;
        }
        return Ok(changes);
    }

    // No row for this node id. If a row already exists under the operator-
    // visible name (from a prior node identity that's since been replaced),
    // remove it before inserting the new one so the unique constraint and
    // PK both hold. Operator attachments on that row are dropped in this
    // case, which matches the design intent: a node-id change is "the
    // host identity changed" and attachments shouldn't silently follow.
    let name = SiteIngressName::new_unchecked(TAILSCALE_INGRESS_NAME);
    // spec: IDN#reserved-names — a manual row under this name is the
    // operator's. Falling through to `create` collided on the primary key
    // every poll, so the provider livelocked and the operator's row stayed
    // stale forever.
    if let Some(existing) = site_ingresses::get(db, &name)? {
        if !existing.source.is_discovered() {
            warn!(
                "tailscale: a manually-created site ingress holds the name \
                 {TAILSCALE_INGRESS_NAME:?}; not creating the discovered one. Rename or remove \
                 it to let discovery take over."
            );
            return Ok(changes);
        }
        let attachments = crate::runtime::site_ingress_attachments::list_for_ingress(db, &name)?;
        site_ingresses::delete(db, &name)?;
        changes.push(Change::Deleted {
            def: existing.clone(),
            attachments,
        });
        info!(
            stale_node_id = ?match &existing.source {
                SiteIngressSource::Discovered { key, .. } => key.as_str(),
                SiteIngressSource::Manual => "",
            },
            new_node_id = %identity.node_id,
            "tailscale: node identity changed; replacing discovered ingress"
        );
    }

    let def = SiteIngressDef {
        name,
        hostname: identity.hostname.clone(),
        description: Some("Auto-discovered Tailscale identity".to_owned()),
        source: SiteIngressSource::Discovered {
            provider: DiscoveryProvider::Tailscale,
            key: identity.node_id.clone(),
        },
        tls_provider: TlsProvider::Tailscale,
        stale: false,
        created_at: now.to_string(),
    };
    site_ingresses::create(db, &def)?;
    info!(
        hostname = %def.hostname,
        node_id = %identity.node_id,
        "tailscale: discovered ingress created"
    );
    changes.push(Change::Created(def));
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::db::Db;

    fn mkdb() -> Db {
        Db::open_in_memory().expect("open in-memory db")
    }

    fn fake_identity(host: &str, node_id: &str) -> DiscoveredIdentity {
        DiscoveredIdentity {
            hostname: host.to_owned(),
            node_id: node_id.to_owned(),
            backend_running: true,
        }
    }

    // spec: FLT#host-faults
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unreachable_socket_files_tailscale_unreachable_after_five_polls() {
        let db = DbHandle::open_in_memory().expect("open");
        let dir = tempfile::tempdir().unwrap();
        let provider = TailscaleProvider::new(
            db.clone(),
            TailscaleConfig {
                socket_path: dir.path().join("no-such.sock"),
                poll_interval: Duration::from_millis(5),
            },
            seedling_protocol::events::new_event_channel(),
        );
        let handle = Arc::clone(&provider).spawn();

        let filed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let held = tokio::task::block_in_place(|| {
                    db.call(|db| {
                        crate::runtime::faults::list_active_faults(
                            db,
                            Some(&seedling_protocol::names::AppName::new_unchecked("_system")),
                        )
                        .unwrap()
                        .iter()
                        .any(|f| f.kind == "tailscale_unreachable")
                    })
                });
                if held {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        handle.abort();
        assert!(filed.is_ok(), "an unreachable socket never faulted");
    }

    // spec: LINUX#tailnet-interface
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_poll_keeps_the_hosts_addresses_and_a_failed_one_leaves_them() {
        let db = DbHandle::open_in_memory().expect("open");
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("tailscaled.sock");
        let status = r#"{
            "BackendState": "Running",
            "TailscaleIPs": ["100.64.0.9", "fd7a:115c:a1e0::9"]
        }"#;
        let api = console::tests::local_api::serve(&socket, status, "{}");
        let provider = TailscaleProvider::new(
            db.clone(),
            TailscaleConfig {
                socket_path: socket.clone(),
                ..TailscaleConfig::default()
            },
            seedling_protocol::events::new_event_channel(),
        );
        let kept = || {
            let last = db.call(addresses::last).unwrap();
            last.iter().map(ToString::to_string).collect::<Vec<_>>()
        };

        provider.poll_once().await.unwrap();
        assert_eq!(kept(), ["100.64.0.9", "fd7a:115c:a1e0::9"]);

        api.abort();
        std::fs::remove_file(&socket).unwrap();
        provider.poll_once().await.unwrap_err();
        assert_eq!(kept(), ["100.64.0.9", "fd7a:115c:a1e0::9"]);
    }

    #[test]
    fn parses_status_payload() {
        let body = serde_json::json!({
            "Self": {
                "ID": "n-abc123",
                "DNSName": "host.tailnet.ts.net.",
            },
            "BackendState": "Running",
        });
        let payload: StatusPayload = serde_json::from_value(body).unwrap();
        let id = parse_identity(&payload).expect("identity present");
        assert_eq!(id.hostname, "host.tailnet.ts.net");
        assert_eq!(id.node_id, "n-abc123");
        assert!(id.backend_running);
    }

    #[test]
    fn parse_returns_none_when_self_missing() {
        let body = serde_json::json!({ "BackendState": "Running" });
        let payload: StatusPayload = serde_json::from_value(body).unwrap();
        assert!(parse_identity(&payload).is_none());
    }

    #[test]
    fn parse_marks_logged_out_backend() {
        let body = serde_json::json!({
            "Self": { "ID": "n-1", "DNSName": "host.ts.net" },
            "BackendState": "NeedsLogin",
        });
        let payload: StatusPayload = serde_json::from_value(body).unwrap();
        let id = parse_identity(&payload).unwrap();
        assert!(!id.backend_running);
    }

    #[test]
    fn upsert_inserts_first_time() {
        let db = mkdb();
        let id = fake_identity("host.tailnet.ts.net", "n-1");
        upsert_discovered_row(&db, &id, &Timestamp::now()).unwrap();
        let name = SiteIngressName::new(TAILSCALE_INGRESS_NAME).unwrap();
        let row = site_ingresses::get(&db, &name).unwrap().unwrap();
        assert_eq!(row.hostname, "host.tailnet.ts.net");
        assert_eq!(row.tls_provider, TlsProvider::Tailscale);
        assert!(matches!(
            row.source,
            SiteIngressSource::Discovered {
                provider: DiscoveryProvider::Tailscale,
                ..
            }
        ));
        assert!(!row.stale);
    }

    #[test]
    fn upsert_renames_in_place_on_dns_change() {
        let db = mkdb();
        let id1 = fake_identity("old.tailnet.ts.net", "n-1");
        upsert_discovered_row(&db, &id1, &Timestamp::now()).unwrap();
        let id2 = fake_identity("new.tailnet.ts.net", "n-1");
        upsert_discovered_row(&db, &id2, &Timestamp::now()).unwrap();
        let name = SiteIngressName::new(TAILSCALE_INGRESS_NAME).unwrap();
        let row = site_ingresses::get(&db, &name).unwrap().unwrap();
        assert_eq!(row.hostname, "new.tailnet.ts.net");
        match row.source {
            SiteIngressSource::Discovered { key, .. } => assert_eq!(key, "n-1"),
            _ => panic!("source should remain discovered"),
        }
    }

    #[test]
    fn upsert_replaces_row_on_node_id_change() {
        let db = mkdb();
        upsert_discovered_row(&db, &fake_identity("a.ts.net", "n-1"), &Timestamp::now()).unwrap();
        upsert_discovered_row(&db, &fake_identity("b.ts.net", "n-2"), &Timestamp::now()).unwrap();
        let name = SiteIngressName::new(TAILSCALE_INGRESS_NAME).unwrap();
        let row = site_ingresses::get(&db, &name).unwrap().unwrap();
        assert_eq!(row.hostname, "b.ts.net");
        match row.source {
            SiteIngressSource::Discovered { key, .. } => assert_eq!(key, "n-2"),
            _ => panic!("source should be discovered"),
        }
    }

    #[test]
    fn upsert_clears_stale_when_seen_again() {
        let db = mkdb();
        let id = fake_identity("host.ts.net", "n-1");
        upsert_discovered_row(&db, &id, &Timestamp::now()).unwrap();
        let name = SiteIngressName::new(TAILSCALE_INGRESS_NAME).unwrap();
        site_ingresses::set_stale(&db, &name, true).unwrap();
        upsert_discovered_row(&db, &id, &Timestamp::now()).unwrap();
        let row = site_ingresses::get(&db, &name).unwrap().unwrap();
        assert!(!row.stale);
    }

    // spec: INGM#discovery-refresh
    // The provider's own changes are events with no actor: whatever started the
    // poll, the changes are the provider's.
    #[test]
    fn a_polls_changes_are_reported_without_an_actor() {
        let db = mkdb();
        let events = seedling_protocol::events::new_event_channel();
        let mut rx = events.subscribe();
        let provider = TailscaleProvider::new(
            DbHandle::open_in_memory().expect("open"),
            TailscaleConfig::default(),
            events,
        );
        let types = |rx: &mut seedling_protocol::events::EventReceiver| {
            let mut out = Vec::new();
            while let Ok(e) = rx.try_recv() {
                out.push(serde_json::to_value(&e).unwrap());
            }
            out
        };
        let apply = |host: &str, node: &str| {
            for change in
                upsert_discovered_row(&db, &fake_identity(host, node), &Timestamp::now()).unwrap()
            {
                provider.report(&change);
            }
        };

        apply("a.ts.net", "n-1");
        apply("a.ts.net", "n-1");
        apply("b.ts.net", "n-1");
        apply("c.ts.net", "n-2");
        let seen = types(&mut rx);
        let kinds: Vec<_> = seen.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "SiteIngressCreated",
                "SiteIngressUpdated",
                "SiteIngressDeleted",
                "SiteIngressCreated"
            ]
        );
        assert_eq!(seen[0]["source"], "discovered");
        assert_eq!(seen[0]["discovered_provider"], "tailscale");
        assert_eq!(seen[1]["hostname"], "b.ts.net");
        assert_eq!(seen[2]["source"], "discovered");
        assert!(seen.iter().all(|e| e.get("actor").is_none()), "{seen:?}");
    }
}
