//! The readiness pass over every live Postgres database, and the fault it
//! holds for each one that is not ready.

use std::collections::BTreeMap;

use tracing::error;

use super::Reconciler;
use crate::runtime::{
    faults::{self, FaultKey, FaultMeta, FaultScope},
    postgres::{
        clusters,
        readiness::{self, Standing, Standings},
    },
};

/// The fault held for a live Postgres database that is not ready.
pub(super) const NOT_READY_FAULT: &str = "postgres_database_not_ready";

impl Reconciler {
    /// Bring every live Postgres database ready on its cluster, record how each
    /// stands for the actuator, and hold [`NOT_READY_FAULT`] for those that are
    /// not.
    ///
    /// A pass that did not cover every live database records what it did
    /// reach and holds its faults as they were: a database it did not reach is
    /// absent from the result, which is not the same as ready.
    // spec: PGDA#readiness
    pub(super) async fn reconcile_postgres_databases(&self) {
        let clusters = match self.db.call(clusters::list) {
            Ok(clusters) => clusters,
            Err(e) => {
                error!("reading the Postgres clusters for their databases: {e}");
                return;
            }
        };
        let mut covered = Standings::new();
        let mut complete = true;
        for cluster in clusters {
            let (name, cipher) = (cluster.name.clone(), std::sync::Arc::clone(&self.cipher));
            let live = match self.db.call(move |db| readiness::live(db, &cipher, &name)) {
                Ok(live) => live,
                Err(e) => {
                    error!(cluster = %cluster.name, "reading the cluster's live databases: {e}");
                    complete = false;
                    continue;
                }
            };
            let sockets = self.driver.volume_store.postgres_socket_dir(&cluster.name);
            covered.extend(
                readiness::standings_of(
                    &sockets,
                    &cluster,
                    &self.db,
                    &live,
                    &self.driver.postgres_databases,
                )
                .await,
            );
        }
        self.driver
            .postgres_databases
            .record(covered.clone(), complete);
        if !complete {
            return;
        }
        let not_ready: BTreeMap<FaultKey, (FaultMeta, String)> = covered
            .iter()
            .filter_map(|((app, database), standing)| match standing {
                Standing::Ready => None,
                Standing::NotReady(reason) => Some((
                    FaultKey::new(app, NOT_READY_FAULT, database),
                    (
                        FaultMeta::default(),
                        format!("Postgres database '{database}' is not ready: {reason}"),
                    ),
                )),
            })
            .collect();
        let synced = self.db.call(move |db| {
            faults::sync_faults(
                db,
                &FaultScope::Kind(NOT_READY_FAULT.to_owned()),
                &not_ready,
            )
        });
        if let Err(e) = synced {
            error!("holding the Postgres databases' not-ready faults: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        oi::test_support::TestOi,
        runtime::postgres::{
            clusters::{self, ClusterRecord},
            mappings,
        },
        system::reconcile::tests::test_reconciler,
    };

    fn app() -> seedling_protocol::names::AppName {
        seedling_protocol::names::AppName::new("shop").unwrap()
    }

    fn held(oi: &TestOi) -> Vec<(String, String)> {
        let app = app();
        oi.state
            .db
            .call(move |db| faults::list_active_faults(db, Some(&app)).unwrap())
            .into_iter()
            .filter(|f| f.kind == NOT_READY_FAULT)
            .map(|f| (f.subject, f.description))
            .collect()
    }

    // spec: PGDA#readiness
    // spec: FLT#app-faults
    #[test]
    fn a_live_database_on_a_cluster_that_is_not_running_is_not_ready_and_clears_once_unmapped() {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": "shop", "script": r#"app.postgres("orders");"# }),
        )
        .expect("registers");
        oi.install("shop");
        oi.state.db.call(|db| {
            clusters::insert(db, &ClusterRecord::for_tests("main")).unwrap();
            mappings::insert(
                db,
                &seedling_protocol::names::AppName::new("shop").unwrap(),
                "orders",
                &seedling_protocol::names::PostgresClusterName::new("main").unwrap(),
                false,
            )
            .unwrap();
        });
        let reconciler = test_reconciler(&oi);

        oi.block_on(reconciler.reconcile_postgres_databases());

        let faults = held(&oi);
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].0, "orders");
        assert!(
            faults[0].1.contains("cluster main is not running"),
            "{}",
            faults[0].1
        );
        assert!(matches!(
            oi.state
                .driver
                .postgres_databases
                .standing(&app(), "orders"),
            Some(Standing::NotReady(_))
        ));

        oi.state
            .db
            .call(|db| mappings::remove(db, &app(), "orders").unwrap());
        oi.block_on(reconciler.reconcile_postgres_databases());
        assert!(held(&oi).is_empty(), "no longer live, so no longer held");
        assert_eq!(
            oi.state
                .driver
                .postgres_databases
                .standing(&app(), "orders"),
            None
        );
    }
}
