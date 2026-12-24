//! A runtime whose clusters are throwaway PostgreSQL servers, for tests of
//! what it does with the databases on them.

use std::collections::BTreeMap;

use seedling_protocol::{
    events::OiEvent,
    names::{AppName, PostgresClusterName},
};
use serde_json::{Value, json};

use crate::{
    oi::test_support::TestOi,
    runtime::postgres::{
        admin::Session,
        clusters::{self, ClusterRecord},
        held::{self, HeldDatabase},
        testing::Server,
    },
    system::reconcile::{Reconciler, tests::test_reconciler},
};

/// The definition most tests register: a database with an additional role.
pub const SCRIPT: &str = r#"app.postgres("orders").role("reporting");"#;

pub struct Rig {
    pub oi: TestOi,
    pub reconciler: Reconciler,
    servers: BTreeMap<&'static str, Server>,
    events: tokio::sync::broadcast::Receiver<OiEvent>,
}

pub type Answer = Result<Value, (String, String)>;

impl Rig {
    /// A runtime with a cluster of each name in `clusters`, each of them
    /// running, or `None` where PostgreSQL is not installed.
    pub fn start(clusters: &[&'static str]) -> Option<Self> {
        let oi = TestOi::new();
        let mut servers = BTreeMap::new();
        for name in clusters {
            let Some(server) = Server::start() else {
                eprintln!("no PostgreSQL server is installed; skipping");
                return None;
            };
            servers.insert(*name, server);
        }
        let rig = Self {
            reconciler: test_reconciler(&oi),
            events: oi.state.event_tx.subscribe(),
            oi,
            servers,
        };
        for name in clusters {
            rig.cluster(name);
            rig.run(name);
        }
        Some(rig)
    }

    /// Record a cluster, with no server.
    pub fn cluster(&self, name: &'static str) {
        self.oi
            .state
            .db
            .call(move |db| clusters::insert(db, &ClusterRecord::for_tests(name)).unwrap());
    }

    fn socket_dir(&self, cluster: &str) -> std::path::PathBuf {
        self.oi
            .state
            .driver
            .volume_store
            .postgres_socket_dir(&PostgresClusterName::new(cluster).unwrap())
    }

    /// Let `cluster` be reached.
    pub fn run(&self, cluster: &str) {
        let at = self.socket_dir(cluster);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&at);
        std::os::unix::fs::symlink(self.servers[cluster].sockets(), at).unwrap();
    }

    /// Have `cluster` not be reached, as one that is not running is not.
    pub fn stop(&self, cluster: &str) {
        std::fs::remove_file(self.socket_dir(cluster)).unwrap();
    }

    pub fn call(&self, method: &str, params: Value) -> Answer {
        self.oi.call(method, params)
    }

    /// Register the app `app` from `script`, and install it.
    pub fn app(&self, app: &str, script: &str) {
        self.call("/apps/create", json!({ "app": app, "script": script }))
            .expect("registers");
        self.oi.install(app);
    }

    /// Register and install `shop`, map its database to `cluster` and make it
    /// ready there, with a row in it.
    pub fn shop_on(&self, cluster: &str) {
        self.app("shop", SCRIPT);
        self.map("shop", cluster, json!({})).expect("maps");
        self.make_ready();
        self.sql(
            cluster,
            "shop_orders",
            "CREATE TABLE kept (note text); INSERT INTO kept VALUES ('here'); \
             ALTER TABLE kept OWNER TO shop_orders",
        );
    }

    pub fn map(&self, app: &str, cluster: &str, extra: Value) -> Answer {
        let mut params = json!({ "app": app, "database": "orders", "cluster": cluster });
        let extra = extra.as_object().unwrap().clone();
        params.as_object_mut().unwrap().extend(extra);
        self.call("/postgres/databases/map", params)
    }

    pub fn unmap(&self) -> Answer {
        self.call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
    }

    pub fn remap(&self, cluster: &str) -> Answer {
        self.call(
            "/postgres/databases/remap",
            json!({ "app": "shop", "database": "orders", "cluster": cluster }),
        )
    }

    /// One readiness pass.
    pub fn make_ready(&self) {
        self.oi
            .block_on(self.reconciler.reconcile_postgres_databases());
    }

    /// One pass over the held databases with unfinished work.
    pub fn settle(&mut self) {
        self.oi.block_on(self.reconciler.settle_held_databases());
    }

    /// One pass over them with the wait after an earlier failure passed over,
    /// so that a test need not wait out the back-off.
    pub fn settle_now(&mut self) {
        for pace in self.reconciler.paces.unfinished.values_mut() {
            pace.due = std::time::Instant::now();
        }
        self.settle();
    }

    /// One uninstall phase with the wait after an earlier failed hold passed
    /// over.
    pub fn uninstall_phase_now(&mut self) {
        for pace in self.reconciler.paces.uninstalls.values_mut() {
            pace.due = std::time::Instant::now();
        }
        self.uninstall_phase();
    }

    /// The active `postgres_held_database_stalled` faults: each one's app,
    /// subject and description.
    pub fn stalled_faults(&self) -> Vec<(String, String, String)> {
        self.oi.state.db.call(|db| {
            crate::runtime::faults::list_active_faults(db, None)
                .unwrap()
                .into_iter()
                .filter(|fault| fault.kind == super::STALLED_FAULT)
                .map(|fault| (fault.app.to_string(), fault.subject, fault.description))
                .collect()
        })
    }

    /// One uninstall phase.
    pub fn uninstall_phase(&mut self) {
        let (apps, _) = self.reconciler.snapshot_all_apps();
        self.oi.block_on(
            self.reconciler
                .run_uninstall_phase(&apps, &std::collections::HashMap::new()),
        );
    }

    /// Start the runtime again, as far as the reconciler's memory goes.
    pub fn restart_runtime(&mut self) {
        self.reconciler = test_reconciler(&self.oi);
    }

    pub fn session(&self, cluster: &str, dbname: &str) -> Session {
        self.oi
            .block_on(Session::connect(&self.servers[cluster].sockets(), dbname))
            .expect("connects")
    }

    pub fn sql(&self, cluster: &str, dbname: &str, sql: &str) {
        let session = self.session(cluster, dbname);
        self.oi
            .block_on(session.run_for_tests("a test's statements", sql))
            .expect("runs");
    }

    /// The databases on `cluster` that PostgreSQL did not make.
    pub fn databases(&self, cluster: &str) -> Vec<String> {
        let session = self.session(cluster, "postgres");
        self.oi
            .block_on(session.every_database())
            .unwrap()
            .into_iter()
            .filter(|name| !matches!(name.as_str(), "postgres" | "template0" | "template1"))
            .collect()
    }

    /// The roles on `cluster` that PostgreSQL did not make, each with whether
    /// it can log in.
    pub fn roles(&self, cluster: &str) -> Vec<(String, bool)> {
        let session = self.session(cluster, "postgres");
        self.oi
            .block_on(session.every_role())
            .unwrap()
            .into_iter()
            .filter(|(name, _)| name != "postgres" && !name.starts_with("pg_"))
            .collect()
    }

    /// The note [`Self::shop_on`] left in the database, `None` where it has no
    /// table for one.
    pub fn note(&self, cluster: &str, dbname: &str) -> Option<String> {
        let session = self.session(cluster, dbname);
        self.oi.block_on(async {
            session
                .query_text("SELECT to_regclass($1)::text", "kept")
                .await?;
            session
                .query_text("SELECT note FROM kept WHERE note <> $1", "")
                .await
        })
    }

    /// The held databases as listed.
    pub fn held(&self) -> Vec<Value> {
        self.call("/postgres/held/list", json!({}))
            .expect("lists")
            .as_array()
            .unwrap()
            .clone()
    }

    /// The held databases as recorded, whatever their state.
    pub fn records(&self) -> Vec<HeldDatabase> {
        self.oi.state.db.call(|db| held::list(db).unwrap())
    }

    /// The cluster `shop`'s database is mapped to.
    pub fn mapped_to(&self) -> Option<String> {
        let app = AppName::new("shop").unwrap();
        self.oi.state.db.call(move |db| {
            crate::runtime::postgres::mappings::get(db, &app, "orders")
                .unwrap()
                .map(|mapping| mapping.cluster.to_string())
        })
    }

    /// `shop`'s database as `/postgres/databases/list` gives it.
    pub fn listed(&self) -> Value {
        self.call("/postgres/databases/list", json!({})).unwrap()[0].clone()
    }

    /// The Postgres database events announced since the last call.
    pub fn events(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .map(|event| serde_json::to_value(event).unwrap())
            .filter(|event| {
                let kind = event["type"].as_str().unwrap();
                kind.starts_with("PostgresDatabase") || kind.starts_with("PostgresHeld")
            })
            .collect()
    }

    /// The active `postgres_hold_failed` faults of `shop`: each one's subject
    /// and description.
    pub fn hold_faults(&self) -> Vec<(String, String)> {
        let app = AppName::new("shop").unwrap();
        self.oi.state.db.call(move |db| {
            crate::runtime::faults::list_active_faults(db, Some(&app))
                .unwrap()
                .into_iter()
                .filter(|fault| fault.kind == super::HOLD_FAULT)
                .map(|fault| (fault.subject, fault.description))
                .collect()
        })
    }

    pub fn uninstall(&self) {
        self.call("/apps/uninstall", json!({ "app": "shop" }))
            .expect("begins to uninstall");
    }

    pub fn is_installed_or_uninstalling(&self) -> bool {
        *self
            .oi
            .state
            .registry
            .read()
            .get("shop")
            .unwrap()
            .phase
            .lock()
            != crate::runtime::AppPhase::NotInstalled
    }
}
