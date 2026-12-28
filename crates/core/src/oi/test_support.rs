//! In-memory OI harness for handler tests: a real [`OiState`] wired to the
//! stub system fleet, an in-memory database, and a test cipher, so tests can
//! drive [`dispatch`](super::handler::dispatch) end to end without podman,
//! systemd, Caddy, or the network.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use parking_lot::{Mutex, RwLock};
use rustls_pki_types::PrivatePkcs8KeyDer;
use seedling_protocol::actor::Actor;
use seedling_protocol::events::{EventSenderWithActor, new_event_channel};
use serde_json::{Value, json};

use crate::ScriptLimits;
use crate::oi::handler::{RequestCtx, dispatch, dispatch_mesh};
use crate::oi::state::OiState;
use crate::runtime::apps::AppRegistry;
use crate::runtime::backups::{Backups, Paths, runner::testing::FakeRunner};
use crate::runtime::db::DbHandle;
use crate::runtime::definition::fetch::testing::FakeRegistry;
use crate::runtime::operations::Engine;
use crate::runtime::scheduler::Scheduler;
use crate::runtime::secrets::Cipher;
use crate::runtime::tls::issuance::Coordinator;
use crate::system::{System, stub::StubContainerRuntime};

/// Minimal BSL script: one app with one deployment and a scalable container.
pub(crate) const MINIMAL_SCRIPT: &str = r#"
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .scale(1..=4);
"#;

/// [`MINIMAL_SCRIPT`] plus a plaintext and a secret param.
pub(crate) const PARAMS_SCRIPT: &str = r#"
    app.param("greeting")
        .required(false)
        .description("plain text param");
    app.param("api-key")
        .kind("password")
        .required(false);
    app.deployment("web")
        .image("docker.io/library/nginx:1.29");
"#;

/// What a shell session that has already ended wrote to its stderr, read
/// from the session's stdout and stderr streams in the order the server
/// opens them.
pub async fn shell_stderr(client: &seedling_protocol::client::OiClient) -> String {
    let _stdout = client.accept_uni().await.expect("stdout");
    let mut stderr = client.accept_uni().await.expect("stderr");
    let written = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stderr.read_to_end(1 << 16),
    )
    .await
    .expect("stderr is closed")
    .expect("stderr is read");
    String::from_utf8_lossy(&written).into_owned()
}

/// Limits under which a script that loops forever runs for a second of
/// processor time and is then stopped at the evaluation time limit.
pub fn runaway_limits() -> ScriptLimits {
    ScriptLimits {
        max_operations: 0,
        max_evaluation_time: 1,
        ..ScriptLimits::default()
    }
}

/// A fully-wired in-memory OI: call [`TestOi::call`] with a method path and
/// params to exercise the same dispatch path the QUIC server uses.
pub(crate) struct TestOi {
    pub state: Arc<OiState>,
    /// The in-memory registry definitions are fetched from.
    pub registry: Arc<FakeRegistry>,
    pub ctx: RequestCtx,
    /// What the state's backups run through, which snapshots nothing.
    pub backup_runner: Arc<FakeRunner>,
    pub mesh_process: Arc<crate::runtime::mesh::stub::StubMesh>,
    /// Handlers spawn tokio tasks (lifecycle operations, re-evaluations), so
    /// keep a runtime alive and enter it around every dispatch.
    rt: tokio::runtime::Runtime,
    _data_dir: tempfile::TempDir,
}

impl TestOi {
    pub fn new() -> Self {
        Self::build(None, None, None, ScriptLimits::default(), None, None)
    }

    /// A harness whose mesh process has been started and answers.
    pub fn with_mesh() -> Self {
        let oi = Self::new();
        oi.rt.spawn(Arc::clone(&oi.state.mesh).keep_running());
        oi.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(60), async {
                while oi.state.mesh.running().is_err() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the mesh process answers");
        });
        oi
    }

    /// A harness whose evaluations run under `script_limits`.
    pub fn with_script_limits(script_limits: ScriptLimits) -> Self {
        Self::build(None, None, None, script_limits, None, None)
    }

    /// A harness whose daemon runs the Tailscale discovery provider, which has
    /// not polled.
    pub fn with_tailscale_provider() -> Self {
        let provider = crate::runtime::tailscale::TailscaleProvider::new(
            DbHandle::open_in_memory().expect("open in-memory db"),
            crate::runtime::tailscale::TailscaleConfig::default(),
            new_event_channel(),
        );
        Self::build(
            None,
            None,
            Some(provider),
            ScriptLimits::default(),
            None,
            None,
        )
    }

    /// A harness running over `driver` rather than the stub system.
    pub fn with_driver(driver: Arc<System>) -> Self {
        Self::build(
            Some(driver),
            None,
            None,
            ScriptLimits::default(),
            None,
            None,
        )
    }

    /// A harness with the stub container runtime it runs over, for a test to
    /// put containers in.
    pub fn with_containers() -> (Self, Arc<StubContainerRuntime>) {
        let runtime = Arc::new(StubContainerRuntime::new("/nonexistent".into()));
        let oi = Self::build(
            None,
            Some(Arc::clone(&runtime) as _),
            None,
            ScriptLimits::default(),
            None,
            None,
        );
        (oi, runtime)
    }

    /// A harness whose container runtime fails every call, as when podman
    /// could not be reached.
    pub fn with_unreadable_containers() -> Self {
        Self::build(
            None,
            Some(Arc::new(
                crate::system::unavailable::UnavailableContainerRuntime,
            )),
            None,
            ScriptLimits::default(),
            None,
            None,
        )
    }

    /// A harness whose Canopy link reaches Canopy through `connector` and
    /// enrols through `enroller`.
    pub fn with_canopy(
        connector: Arc<dyn crate::runtime::canopy::link::Connector>,
        enroller: Arc<dyn crate::runtime::canopy::enrolment::Enroller>,
    ) -> Self {
        Self::build(
            None,
            None,
            None,
            ScriptLimits::default(),
            Some((connector, enroller)),
            None,
        )
    }

    /// A harness whose host checks and facts come from `source` rather than
    /// the stub system's.
    pub fn with_host_source(source: Arc<dyn crate::system::host_report::HostSource>) -> Self {
        Self::build(
            None,
            None,
            None,
            ScriptLimits::default(),
            None,
            Some(source),
        )
    }

    /// A harness whose console address is read from `console` rather than from
    /// Tailscale.
    pub fn with_console_source(console: Arc<dyn crate::runtime::host::ConsoleSource>) -> Self {
        Self::build_with_console(
            None,
            None,
            None,
            ScriptLimits::default(),
            None,
            None,
            Some(console),
        )
    }

    /// A harness whose OI reaches containers through `container_runtime`
    /// rather than the stub system's.
    pub fn with_container_runtime(
        container_runtime: Arc<dyn crate::system::ContainerRuntime>,
    ) -> Self {
        Self::build(
            None,
            Some(container_runtime),
            None,
            ScriptLimits::default(),
            None,
            None,
        )
    }

    fn build(
        driver: Option<Arc<System>>,
        container_runtime: Option<Arc<dyn crate::system::ContainerRuntime>>,
        tailscale_provider: Option<Arc<crate::runtime::tailscale::TailscaleProvider>>,
        script_limits: ScriptLimits,
        canopy: Option<(
            Arc<dyn crate::runtime::canopy::link::Connector>,
            Arc<dyn crate::runtime::canopy::enrolment::Enroller>,
        )>,
        host_source: Option<Arc<dyn crate::system::host_report::HostSource>>,
    ) -> Self {
        Self::build_with_console(
            driver,
            container_runtime,
            tailscale_provider,
            script_limits,
            canopy,
            host_source,
            None,
        )
    }

    fn build_with_console(
        driver: Option<Arc<System>>,
        container_runtime: Option<Arc<dyn crate::system::ContainerRuntime>>,
        tailscale_provider: Option<Arc<crate::runtime::tailscale::TailscaleProvider>>,
        script_limits: ScriptLimits,
        canopy: Option<(
            Arc<dyn crate::runtime::canopy::link::Connector>,
            Arc<dyn crate::runtime::canopy::enrolment::Enroller>,
        )>,
        host_source: Option<Arc<dyn crate::system::host_report::HostSource>>,
        console: Option<Arc<dyn crate::runtime::host::ConsoleSource>>,
    ) -> Self {
        let data_dir = tempfile::tempdir().expect("create temp data dir");
        let driver = driver.unwrap_or_else(|| {
            System::setup_stubbed(
                data_dir.path(),
                std::sync::Arc::new(crate::system::stub::StubVolumeStorage::default()),
                std::sync::Arc::new(crate::system::stub::StubJournal),
                Arc::new(Cipher::for_tests()),
            )
            .expect("stub system setup")
            .0
        });
        let db = DbHandle::open_in_memory().expect("open in-memory db");
        let cipher = Arc::new(Cipher::for_tests());
        let registry = Arc::new(FakeRegistry::default());
        let event_tx = new_event_channel();
        let actor = Arc::new(Actor {
            kind: Some("test".into()),
            id: Some("test-suite".into()),
            display: None,
            session: None,
        });

        let engine = Arc::new(Engine {
            registry: Arc::new(RwLock::new(AppRegistry::new())),
            db: db.clone(),
            db_path: crate::runtime::db::db_path(data_dir.path()),
            scheduler: Arc::new(Mutex::new(Scheduler::new())),
            tick_notify: Arc::new(tokio::sync::Notify::new()),
            container_runtime: container_runtime.unwrap_or_else(|| Arc::clone(&driver.container)),
            driver,
            event_tx: event_tx.clone(),
            script_limits,
            cipher: Arc::clone(&cipher),
            gate_runtime: Arc::new(crate::runtime::gates::GateRuntime::new()),
        });
        let canopy = Arc::new(match canopy {
            Some((connector, enroller)) => crate::runtime::canopy::link::CanopyLink::load_with(
                db.clone(),
                Arc::clone(&cipher),
                Instant::now(),
                connector,
                enroller,
            ),
            None => crate::runtime::canopy::link::CanopyLink::load(
                db.clone(),
                Arc::clone(&cipher),
                Instant::now(),
            ),
        });
        let mesh_process = Arc::new(crate::runtime::mesh::stub::StubMesh::default());
        let mesh = crate::runtime::mesh::Mesh::new(
            Arc::clone(&mesh_process) as _,
            crate::runtime::mesh::Around {
                db: db.clone(),
                events: event_tx.clone(),
                sealed: true,
                container_networks: Vec::new(),
                targets: crate::runtime::mesh::targets::Targets {
                    apps: Arc::clone(&engine.registry),
                    instances: Arc::new(crate::runtime::registry::DbInstanceRegistry::new(
                        db.clone(),
                    )),
                    node_prefix: "fd5e:ed11:9000::/48".parse().expect("valid /48"),
                    names: None,
                },
                canopy: Arc::clone(&canopy),
                tick_notify: Arc::clone(&engine.tick_notify),
            },
        );
        std::fs::create_dir_all(data_dir.path().join("logs")).expect("create the log directory");
        let backup_runner = FakeRunner::new();
        let journal_staging = crate::runtime::backups::journal::JournalStaging::new(
            db.clone(),
            Arc::clone(&canopy),
            Arc::new(crate::system::stub::StubJournal),
            data_dir.path().join("journal-staging"),
            crate::runtime::backups::journal::testing::roomy(),
            Arc::new(jiff::Timestamp::now),
        );
        let backups = Backups::with_runner(
            db.clone(),
            Arc::clone(&canopy),
            Arc::clone(&cipher),
            event_tx.clone(),
            Paths {
                staging: data_dir.path().join("backup-staging"),
                audit_log: data_dir.path().join("logs").join("audit.log"),
            },
            journal_staging,
            Arc::clone(&mesh),
            Arc::clone(&backup_runner) as _,
            Arc::new(jiff::Timestamp::now),
        );
        let state = Arc::new(OiState {
            registry: Arc::clone(&engine.registry),
            spki_fingerprint: OnceLock::new(),
            start_time: Instant::now(),
            started_at: jiff::Timestamp::now(),
            db: engine.db.clone(),
            scheduler: Arc::clone(&engine.scheduler),
            tick_notify: Arc::clone(&engine.tick_notify),
            db_path: engine.db_path.clone(),
            trusted_keys: crate::oi::auth::new_trusted_keys(),
            shells: crate::oi::shells::ShellRegistry::new(),
            forwards: crate::oi::forwards::ForwardRegistry::new(),
            web_listeners: crate::oi::web_listeners::WebListeners::new(),
            canopy,
            backups,
            container_runtime: Arc::clone(&engine.container_runtime),
            driver: Arc::clone(&engine.driver),
            node_prefix: "fd5e:ed11:9000::/48".parse().expect("valid /48"),
            event_tx: engine.event_tx.clone(),
            script_limits: engine.script_limits.clone(),
            dns_servers: Vec::new(),
            cipher: Arc::clone(&engine.cipher),
            secret_key: crate::runtime::secrets::key_file::KeyForm::Sealed,
            tls_coordinator: Coordinator::new(db, cipher),
            caddy_data_path: tokio::sync::OnceCell::new(),
            tailscale_provider,
            site_resolver: None,
            definition_registry: Arc::clone(&registry) as _,
            gate_runtime: Arc::clone(&engine.gate_runtime),
            metrics: Arc::new(crate::runtime::metrics::MetricsState::in_memory()),
            mesh,
            host: crate::runtime::host::HostReporting::new(
                host_source.unwrap_or_else(|| Arc::new(crate::system::stub::StubHostSource)),
                console.unwrap_or_else(|| {
                    Arc::new(crate::runtime::tailscale::TailscaleConsole::new(
                        crate::runtime::tailscale::DEFAULT_SOCKET_PATH.into(),
                    ))
                }),
                Arc::new(crate::runtime::host::RuntimeVolumeRecords::new(
                    engine.db.clone(),
                    Arc::clone(&engine.driver),
                )),
            ),
            engine,
        });

        // As the daemon does once its state exists: without it the coordinator
        // can make no chain decision, and a test would see the answer given to
        // not knowing rather than the one the daemon gives.
        state
            .tls_coordinator
            .set_environment(Arc::new(crate::oi::state::OiEnvironment::new(&state)));

        let ctx = RequestCtx {
            events: EventSenderWithActor::new(event_tx, actor),
            connection: 0,
        };

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime");

        Self {
            state,
            registry,
            ctx,
            backup_runner,
            mesh_process,
            rt,
            _data_dir: data_dir,
        }
    }

    /// A fresh harness with `name` already registered from [`MINIMAL_SCRIPT`].
    pub fn with_app(name: &str) -> Self {
        let oi = Self::new();
        oi.call(
            "/apps/create",
            json!({ "app": name, "script": MINIMAL_SCRIPT }),
        )
        .expect("register app");
        oi
    }

    /// Install `name`, leaving it `Installed`.
    pub fn install(&self, name: &str) {
        self.call("/apps/install", json!({ "app": name }))
            .expect("install app");
    }

    /// Record a bind site volume `name` whose storage, under `dir`, is on a
    /// filesystem the stub storage cannot ID-map.
    ///
    /// It is recorded as one made before the filesystem under it changed:
    /// creation itself refuses such a path.
    pub fn seed_unmappable_site_volume(&self, dir: &std::path::Path, name: &str) {
        use crate::runtime::site_volumes::{self, SiteVolumeDef, SiteVolumeKind};

        let storage = dir
            .join(crate::system::stub::UNMAPPABLE_COMPONENT)
            .join(name);
        std::fs::create_dir_all(&storage).unwrap();
        let def = SiteVolumeDef {
            name: seedling_protocol::names::SiteVolumeName::new(name).unwrap(),
            kind: SiteVolumeKind::Bind {
                host_path: storage.display().to_string(),
            },
            created_at: jiff::Timestamp::now().to_string(),
        };
        self.state
            .db
            .call(move |db| site_volumes::create(db, &def))
            .unwrap();
    }

    /// Drive a future on the harness's own runtime.
    ///
    /// For handlers that must await — those dispatched from the stream path
    /// rather than the shared sync table. A `#[tokio::test]` cannot be used for
    /// them instead, because dropping this harness drops the runtime it holds,
    /// which panics inside an async context.
    pub fn block_on<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    /// Enter the harness's own runtime, as a dispatch does, so that a piece of
    /// a handler called on its own may await what the handler awaits.
    pub fn entered(&self) -> tokio::runtime::EnterGuard<'_> {
        self.rt.enter()
    }

    /// Dispatch `method` with `params` and return the parsed `result` value,
    /// or the error `(code, message)` pair.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, (String, String)> {
        if method.starts_with("/mesh/") {
            let answered = dispatch_mesh(&self.state, method, params, &self.ctx);
            return Self::answered(&self.block_on(answered));
        }
        let request = serde_json::to_vec(&json!({ "method": method, "params": params }))
            .expect("request serialisation never fails");
        self.call_raw(&request)
    }

    /// [`TestOi::call`] as `actor`, on connection `connection`.
    pub fn call_from(
        &self,
        actor: Actor,
        connection: usize,
        method: &str,
        params: Value,
    ) -> Result<Value, (String, String)> {
        let ctx = RequestCtx {
            events: EventSenderWithActor::new(self.state.event_tx.clone(), Arc::new(actor)),
            connection,
        };
        let request = serde_json::to_vec(&json!({ "method": method, "params": params }))
            .expect("request serialisation never fails");
        self.call_raw_with(&request, &ctx)
    }

    /// Dispatch a raw request payload (possibly malformed) through the same
    /// path the QUIC server uses.
    pub fn call_raw(&self, request: &[u8]) -> Result<Value, (String, String)> {
        self.call_raw_with(request, &self.ctx)
    }

    fn call_raw_with(&self, request: &[u8], ctx: &RequestCtx) -> Result<Value, (String, String)> {
        let _guard = self.rt.enter();
        Self::answered(&dispatch(&self.state, request, ctx))
    }

    fn answered(response: &[u8]) -> Result<Value, (String, String)> {
        let mut response: Value = serde_json::from_slice(response).expect("response is valid JSON");
        if let Some(error) = response.get("error") {
            Err((
                error["code"].as_str().unwrap_or_default().to_owned(),
                error["message"].as_str().unwrap_or_default().to_owned(),
            ))
        } else {
            Ok(response["result"].take())
        }
    }
}

mod tests {
    use super::*;

    // spec: STS#liveness
    #[test]
    fn ping_round_trips_through_dispatch() {
        let oi = TestOi::new();
        let result = oi.call("/server/ping", json!({}));
        assert_eq!(result.unwrap(), json!({}));
    }

    // spec: STS#server-status
    #[test]
    fn status_reports_empty_registry() {
        let oi = TestOi::new();
        let status = oi.call("/server/status", json!({})).unwrap();
        assert_eq!(status["apps_total"], 0);
        assert_eq!(status["active_faults"], 0);
        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    }

    // spec: STS#server-status
    // The field was the literal 0, so the summary reported no operation in
    // progress however busy the runtime was. Driving one through the
    // scheduler is what distinguishes a derived count from a constant.
    #[test]
    fn status_counts_an_operation_in_progress() {
        use seedling_protocol::events::OperationTarget;
        use seedling_protocol::names::{ActionName, AppName};

        let oi = TestOi::new();
        let idle = oi.call("/server/status", json!({})).unwrap();
        assert_eq!(idle["active_operations"], 0, "idle runtime");

        let app = AppName::new("statusapp").expect("app name");
        let action = ActionName::new("install").expect("action name");
        oi.state.scheduler.lock().admit(
            &app,
            &OperationTarget::Action(action),
            crate::runtime::param_map::ParamMap::default(),
            1,
            "test",
            &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
            None,
        );

        let busy = oi.call("/server/status", json!({})).unwrap();
        assert_eq!(busy["active_operations"], 1, "one operation active");
    }

    const ACTION_SCRIPT: &str = r#"
        app.deployment("web").image("docker.io/library/nginx:1.29");
        app.on_action("refresh", |rt, _p| {}, #{
            params: #{ token: #{ kind: "text", secret: true, required: false } },
        });
    "#;

    /// Register `app`, installed, with an action, and hold the scheduler with
    /// an operation of another app so that a request for `app` queues.
    fn oi_with_a_busy_scheduler(app: &str) -> TestOi {
        use seedling_protocol::events::OperationTarget;
        use seedling_protocol::names::{ActionName, AppName};
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": app, "script": ACTION_SCRIPT }),
        )
        .unwrap();
        *oi.state.registry.read().get(app).unwrap().phase.lock() =
            crate::runtime::apps::AppPhase::Installed;
        oi.state.scheduler.lock().admit(
            &AppName::new("blocker").unwrap(),
            &OperationTarget::Action(ActionName::new("install").unwrap()),
            crate::runtime::param_map::ParamMap::default(),
            1,
            "test",
            &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
            None,
        );
        oi
    }

    // spec: OPS#concurrency
    #[test]
    fn a_queued_request_is_persisted_with_its_params_protected_and_cleared_when_it_starts() {
        let oi = oi_with_a_busy_scheduler("demo");
        let result = oi
            .call(
                "/apps/action/invoke",
                json!({ "app": "demo", "name": "refresh", "params": { "token": "hunter2" } }),
            )
            .unwrap();
        assert_eq!(result["schedule"], "queued");
        let id = result["operation_id"].as_str().unwrap().to_owned();

        let (count, ciphertext, actor): (i64, Vec<u8>, Option<String>) = oi.state.db.call(|db| {
            db.conn
                .query_row(
                    "SELECT COUNT(*), params_ciphertext, actor FROM queued_operations",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap()
        });
        assert_eq!(count, 1);
        assert!(
            !String::from_utf8_lossy(&ciphertext).contains("hunter2"),
            "the params are stored protected"
        );
        assert!(
            actor.unwrap().contains("test-suite"),
            "the requesting actor is kept"
        );

        let restored = oi.state.db.call({
            let cipher = std::sync::Arc::clone(&oi.state.cipher);
            move |db| crate::runtime::history::load_queued_operations(db, &cipher).unwrap()
        });
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].operation_id.0, id);
        assert_eq!(restored[0].params.get("token").unwrap(), "hunter2");
        assert_eq!(
            restored[0].actor.as_ref().unwrap().id.as_deref(),
            Some("test-suite")
        );
    }

    // spec: SCHED#fire-times
    #[test]
    fn a_queued_fire_is_stamped_once_persisted_and_left_unstamped_if_refused() {
        use crate::runtime::{
            db as rdb, scheduler::ScheduleResult, schedules::check_due_schedules,
        };
        let oi = oi_with_a_busy_scheduler("demo");
        let app = seedling_protocol::names::AppName::new("demo").unwrap();
        let action = seedling_protocol::names::ActionName::new("refresh").unwrap();
        oi.state.db.call({
            let (app, action) = (app.clone(), action.clone());
            move |db| {
                rdb::ensure_schedules(db, &app, &[(action.clone(), "0 * * * *".to_owned())])
                    .unwrap();
                rdb::upsert_schedule_fired(db, &app, &action, "0 * * * *", "2026-04-21T17:05:00Z")
                    .unwrap();
            }
        });
        let now: jiff::Timestamp = "2026-04-21T18:37:22Z".parse().unwrap();
        let phase = Arc::clone(&oi.state.registry.read().get("demo").unwrap().phase);
        let fire = |oi: &TestOi| {
            let mut fired = oi.state.db.call({
                let sched = Arc::clone(&oi.state.scheduler);
                let phase = Arc::clone(&phase);
                move |db| {
                    check_due_schedules(
                        db,
                        &mut sched.lock(),
                        now,
                        &crate::ScriptLimits::default().helpers(),
                        &|_, _, _, _| Ok(crate::runtime::breakers::Standing::Clear),
                        &|_| Some((1, Arc::clone(&phase), Default::default())),
                    )
                }
            });
            assert_eq!(fired.len(), 1);
            assert!(
                !fired[0].accepted,
                "it queued behind the other app's operation"
            );
            fired.remove(0)
        };
        let last_fired = |oi: &TestOi| -> String {
            oi.state.db.call(|db| {
                db.conn
                    .query_row("SELECT last_fired_at FROM action_schedules", [], |r| {
                        r.get(0)
                    })
                    .unwrap()
            })
        };

        // Refused: not persisted, so not stamped, and off the queue.
        oi.state.db.call(|db| {
            db.conn
                .execute_batch("DROP TABLE queued_operations;")
                .unwrap()
        });
        let first = fire(&oi);
        crate::runtime::operations::admission::persist_queued_fire(&oi.state.engine, &first, now);
        assert_eq!(last_fired(&oi), "2026-04-21T17:05:00Z");
        assert_eq!(oi.state.scheduler.lock().queue_iter().count(), 0);

        // Persisted: stamped, so a restart restores it rather than firing again.
        oi.state.db.call(|db| {
            db.conn
                .execute_batch(
                    "CREATE TABLE queued_operations (
                        seq INTEGER PRIMARY KEY AUTOINCREMENT, operation_id TEXT NOT NULL UNIQUE,
                        app TEXT NOT NULL, action TEXT, gate TEXT, trigger TEXT NOT NULL,
                        generation INTEGER NOT NULL,
                        params_ciphertext BLOB NOT NULL, actor TEXT,
                        CHECK ((action IS NULL) != (gate IS NULL)));",
                )
                .unwrap()
        });
        let second = fire(&oi);
        crate::runtime::operations::admission::persist_queued_fire(&oi.state.engine, &second, now);
        assert_eq!(last_fired(&oi), now.to_string());
        let _ = ScheduleResult::Queued;
    }

    // spec: OPS#concurrency
    #[test]
    fn a_request_that_cannot_be_persisted_is_refused_and_not_queued() {
        let oi = oi_with_a_busy_scheduler("demo");
        oi.state.db.call(|db| {
            db.conn
                .execute_batch("DROP TABLE queued_operations;")
                .unwrap();
        });
        let (code, _) = oi
            .call(
                "/apps/action/invoke",
                json!({ "app": "demo", "name": "refresh" }),
            )
            .unwrap_err();
        assert_eq!(code, "internal");
        assert_eq!(
            oi.state.scheduler.lock().queue_iter().count(),
            0,
            "a refused request must not run later"
        );
    }

    // spec: OPS#concurrency
    #[test]
    fn a_restored_request_for_an_unregistered_app_is_discarded_and_the_rest_are_kept() {
        let oi = oi_with_a_busy_scheduler("demo");
        let queued = |app: &str, id: &str| crate::runtime::scheduler::QueuedOperation {
            app: seedling_protocol::names::AppName::new(app).unwrap(),
            target: seedling_protocol::events::OperationTarget::Action(
                seedling_protocol::names::ActionName::new("refresh").unwrap(),
            ),
            operation_id: crate::runtime::barrier::OperationId(id.to_owned()),
            params: crate::runtime::param_map::ParamMap::default(),
            generation: 1,
            trigger: "operator".to_owned(),
            actor: None,
        };
        let ghost = queued("ghost", "op-ghost");
        let real = queued("demo", "op-real");
        for op in [&ghost, &real] {
            let (op, cipher) = (op.clone(), std::sync::Arc::clone(&oi.state.cipher));
            oi.state
                .db
                .call(move |db| crate::runtime::history::save_queued_operation(db, &cipher, &op))
                .unwrap();
        }

        crate::runtime::operations::admission::restore_queue(&oi.state.engine, vec![ghost, real]);

        let queue: Vec<String> = oi
            .state
            .scheduler
            .lock()
            .queue_iter()
            .map(|q| q.operation_id.0.clone())
            .collect();
        assert_eq!(queue, vec!["op-real"]);
        let rows: i64 = oi.state.db.call(|db| {
            db.conn
                .query_row("SELECT COUNT(*) FROM queued_operations", [], |r| r.get(0))
                .unwrap()
        });
        assert_eq!(rows, 1, "the discarded request's record is gone");
    }

    // spec: OPS#unreadable-operation-state
    #[test]
    fn nothing_starts_while_the_persisted_operation_state_is_unreadable() {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": "demo", "script": ACTION_SCRIPT }),
        )
        .unwrap();
        oi.install("demo");
        oi.state.scheduler.lock().set_state_unreadable(true);
        let (code, _) = oi
            .call(
                "/apps/action/invoke",
                json!({ "app": "demo", "name": "refresh" }),
            )
            .unwrap_err();
        assert_eq!(code, "internal");
        assert!(
            oi.state
                .scheduler
                .lock()
                .active()
                .is_none_or(|a| a.target.name() != "refresh"),
            "the refused request did not start"
        );
        oi.state.scheduler.lock().set_state_unreadable(false);
    }

    // spec: WIRE#error-codes
    // A failed read is a failure inside the server, never an answer about the
    // thing asked for.
    #[test]
    fn a_failed_database_read_is_internal() {
        let oi = TestOi::with_app("demo");
        oi.state.db.call(|db| {
            db.conn
                .execute_batch(
                    "DROP TABLE faults; DROP TABLE authorized_keys; DROP TABLE allowed_registries;
                     DROP TABLE tls_dns_providers;",
                )
                .unwrap();
        });
        for (method, params) in [
            ("/faults/list", json!({})),
            ("/keys/list", json!({})),
            ("/registries/list", json!({})),
            ("/tls/dns-providers/list", json!({})),
        ] {
            let (code, _) = oi.call(method, params).unwrap_err();
            assert_eq!(code, "internal", "{method}");
        }
    }

    // spec: IMGM#image-discovery
    #[test]
    fn discovery_with_a_proposed_script_that_fails_is_a_script_error() {
        let oi = TestOi::with_app("demo");
        let (code, _) = oi
            .call(
                "/apps/images/discover",
                json!({ "app": "demo", "proposed_script": "throw \"broken\";" }),
            )
            .unwrap_err();
        assert_eq!(code, "script_error");
    }

    // spec: APPS#removal
    // spec: TRD#deregistration
    #[test]
    fn a_removal_that_cannot_discard_the_apps_state_fails_and_keeps_the_app() {
        let oi = TestOi::with_app("demo");
        oi.state.db.call(|db| {
            db.conn
                .execute_batch("DROP TABLE action_schedules;")
                .unwrap();
        });
        let (code, _) = oi
            .call("/apps/remove", json!({ "app": "demo" }))
            .unwrap_err();
        assert_eq!(code, "internal");
        let listed = oi.call("/apps/list", json!({})).unwrap();
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["name"] == "demo"),
            "the app is still registered"
        );
    }

    // spec: FWD#stopping-a-forward
    #[test]
    fn stopping_a_forward_names_a_malformed_id_and_a_missing_one_apart() {
        let oi = TestOi::new();
        let (code, _) = oi
            .call("/forwards/stop", json!({ "forward_id": "not-a-uuid" }))
            .unwrap_err();
        assert_eq!(code, "requirements_invalid");
        let (code, _) = oi
            .call(
                "/forwards/stop",
                json!({ "forward_id": "6f1c1f5e-3b0b-4c8e-9a43-2d6f2b8f6a10" }),
            )
            .unwrap_err();
        assert_eq!(code, "not_found");
    }

    // spec: WIRE#control-requests
    #[test]
    fn unknown_method_returns_not_found() {
        let oi = TestOi::new();
        let (code, message) = oi.call("/no/such/method", json!({})).unwrap_err();
        assert_eq!(code, "not_found");
        assert!(message.contains("/no/such/method"), "message: {message}");
    }

    // spec: WIRE#control-requests
    #[test]
    fn malformed_request_returns_error_envelope() {
        let oi = TestOi::new();
        let (code, message) = oi.call_raw(b"this is not json").unwrap_err();
        assert_eq!(code, "requirements_invalid");
        assert!(message.contains("invalid request"), "message: {message}");
    }

    // spec: WIRE#control-requests
    #[test]
    fn invalid_params_shape_is_rejected() {
        let oi = TestOi::new();
        // Missing required field.
        let (code, message) = oi.call("/apps/show", json!({})).unwrap_err();
        assert_eq!(code, "requirements_invalid");
        assert!(message.contains("invalid params"), "message: {message}");
        // Wrong type.
        let (code, _) = oi.call("/apps/show", json!({ "app": 42 })).unwrap_err();
        assert_eq!(code, "requirements_invalid");
    }
}

/// A connected QUIC pair over loopback. The server side is what a shell session
/// runs on, the client side is the operator's end of it.
pub(crate) struct Loopback {
    pub(crate) server: noq::Connection,
    pub(crate) client: noq::Connection,
    _endpoints: (noq::Endpoint, noq::Endpoint),
}

pub(crate) async fn loopback() -> Loopback {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("cert");
    let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let server_config =
        noq::ServerConfig::with_single_cert(vec![cert.cert.der().clone()], key.into())
            .expect("server config");
    let server_endpoint =
        noq::Endpoint::server(server_config, "127.0.0.1:0".parse().unwrap()).expect("server");
    let addr = server_endpoint.local_addr().expect("addr");

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).expect("root");
    let client_endpoint = noq::Endpoint::client("127.0.0.1:0".parse().unwrap()).expect("client");
    client_endpoint.set_default_client_config(
        noq::ClientConfig::with_root_certificates(Arc::new(roots)).expect("client config"),
    );

    let accept = {
        let endpoint = server_endpoint.clone();
        tokio::spawn(async move { endpoint.accept().await.expect("incoming").await })
    };
    let client = client_endpoint
        .connect(addr, "localhost")
        .expect("connect")
        .await
        .expect("client connection");
    let server = accept.await.unwrap().expect("server connection");

    Loopback {
        server,
        client,
        _endpoints: (server_endpoint, client_endpoint),
    }
}
