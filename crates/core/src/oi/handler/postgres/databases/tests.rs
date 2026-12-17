use seedling_protocol::{events::OiEvent, names::PostgresClusterName};
use serde_json::{Value, json};

#[cfg(unix)]
use crate::runtime::postgres::testing::Server;
use crate::{
    oi::test_support::TestOi,
    runtime::postgres::clusters::{self, ClusterRecord},
};

fn registered(oi: &TestOi, script: &str) {
    oi.call("/apps/create", json!({ "app": "shop", "script": script }))
        .expect("registers");
}

fn app_with(oi: &TestOi, script: &str) {
    registered(oi, script);
    oi.install("shop");
}

fn cluster(oi: &TestOi, name: &'static str) {
    oi.state
        .db
        .call(move |db| clusters::insert(db, &ClusterRecord::for_tests(name)).unwrap());
}

fn map(oi: &TestOi, cluster: &str) -> Result<Value, (String, String)> {
    oi.call(
        "/postgres/databases/map",
        json!({ "app": "shop", "database": "orders", "cluster": cluster }),
    )
}

fn listed(oi: &TestOi) -> Vec<Value> {
    oi.call("/postgres/databases/list", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// Make the throwaway `server` the one `name`'s socket directory leads to.
///
/// A cluster is reached over a Unix socket, so the tests that talk to a live
/// server run only where there is one.
#[cfg(unix)]
fn serve(oi: &TestOi, name: &str, server: &Server) {
    let at = oi
        .state
        .driver
        .volume_store
        .postgres_socket_dir(&PostgresClusterName::new(name).unwrap());
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&at);
    std::os::unix::fs::symlink(server.sockets(), at).unwrap();
}

// spec: PGM#listing-databases
#[test]
fn a_declared_database_is_listed_with_its_recorded_names_and_no_cluster() {
    let oi = TestOi::new();
    app_with(
        &oi,
        r#"let db = app.postgres("orders"); db.role("reporting"); db.extension("citext");"#,
    );

    let databases = listed(&oi);

    assert_eq!(databases.len(), 1);
    let orders = &databases[0];
    assert_eq!(orders["app"], "shop");
    assert_eq!(orders["database"], "orders");
    assert_eq!(orders["declared"], true);
    assert_eq!(orders["cluster"], Value::Null);
    assert_eq!(orders["extensions"], json!(["citext"]));
    assert_eq!(orders["min_major"], 18);
    assert_eq!(orders["ready"], false);
    assert!(orders["dbname"].as_str().unwrap().starts_with("shop_"));
    assert_eq!(orders["roles"].as_array().unwrap().len(), 2);
    assert!(!orders.to_string().contains("password"));
}

// spec: PGM#mapping-a-database
// spec: PGDA#mappings
#[test]
fn a_database_is_mapped_once_and_the_mapping_is_announced() {
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");

    assert_eq!(map(&oi, "main").unwrap(), json!({ "mapped": true }));
    let second = map(&oi, "main").unwrap_err();
    assert_eq!(second.0, "requirements_invalid");

    assert_eq!(listed(&oi)[0]["cluster"], "main");
    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresDatabaseMapped { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the mapping is announced");
    assert_eq!(event["cluster"], "main");
    assert_eq!(event["adopted"], false);
    let clusters = oi.call("/postgres/clusters/list", json!({})).unwrap();
    assert_eq!(clusters[0]["databases"], 1);
}

// spec: PGM#requests
#[test]
fn a_mapping_names_what_exists() {
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");

    let missing_cluster = map(&oi, "other").unwrap_err();
    assert_eq!(missing_cluster.0, "not_found");
    let missing_app = oi
        .call(
            "/postgres/databases/map",
            json!({ "app": "nobody", "database": "orders", "cluster": "main" }),
        )
        .unwrap_err();
    assert_eq!(missing_app.0, "not_found");
    let missing_database = oi
        .call(
            "/postgres/databases/map",
            json!({ "app": "shop", "database": "nothing", "cluster": "main" }),
        )
        .unwrap_err();
    assert_eq!(missing_database.0, "not_found");
    let bad_name = oi
        .call(
            "/postgres/databases/map",
            json!({ "app": "shop", "database": "Bad Name", "cluster": "main" }),
        )
        .unwrap_err();
    assert_eq!(bad_name.0, "requirements_invalid");
}

// spec: PGM#mapping-a-database
#[test]
fn adopting_and_restoring_together_is_refused_and_restoring_names_holding() {
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    let params = |extra: Value| {
        let mut base = json!({ "app": "shop", "database": "orders", "cluster": "main" });
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        base
    };

    let both = oi
        .call(
            "/postgres/databases/map",
            params(json!({ "adopt": true, "held_database_id": "x" })),
        )
        .unwrap_err();
    assert_eq!(both.0, "requirements_invalid");
    let restore = oi
        .call(
            "/postgres/databases/map",
            params(json!({ "held_database_id": "6f0d8e4a-1c2b-4f6e-9a3d-0123456789ab" })),
        )
        .unwrap_err();
    assert_eq!(restore.0, "requirements_invalid");
    assert!(restore.1.contains("holding"), "{}", restore.1);
}

// spec: PGDA#mappings
#[test]
fn a_cluster_older_than_the_minimum_is_refused() {
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders").min_major(19);"#);
    cluster(&oi, "main");

    let refused = map(&oi, "main").unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("at least 19"), "{}", refused.1);
    assert_eq!(listed(&oi)[0]["cluster"], Value::Null);
}

// spec: PGDA#mappings
#[test]
fn a_mapping_the_cluster_cannot_sustain_is_refused_naming_it() {
    let oi = TestOi::new();
    app_with(
        &oi,
        r#"app.postgres("orders").connections(1000000, 1000000);"#,
    );
    cluster(&oi, "main");

    let refused = map(&oi, "main").unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("main"), "{}", refused.1);
    assert!(refused.1.contains("1000000"), "{}", refused.1);
    assert_eq!(listed(&oi)[0]["cluster"], Value::Null);
}

// spec: PGDA#mappings
#[test]
fn an_update_that_raises_the_minimum_past_what_the_cluster_sustains_is_refused() {
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    map(&oi, "main").unwrap();

    let refused = oi
        .call(
            "/apps/update",
            json!({
                "app": "shop",
                "script": r#"app.postgres("orders").connections(1000000, 1000000);"#,
            }),
        )
        .unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("main"), "{}", refused.1);
    let shown = listed(&oi);
    assert_eq!(shown[0]["cluster"], "main");
}

// spec: PGCL#cluster-deletion
// spec: TRD#deregistration
#[test]
fn a_cluster_and_an_app_with_a_mapping_cannot_be_removed() {
    let oi = TestOi::new();
    registered(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    map(&oi, "main").unwrap();

    let delete = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap_err();
    assert_eq!(delete.0, "requirements_invalid");
    assert!(delete.1.contains("shop/orders"), "{}", delete.1);

    let deregister = oi
        .call("/apps/remove", json!({ "app": "shop" }))
        .unwrap_err();
    assert!(
        deregister.1.contains("holding"),
        "{} {}",
        deregister.0,
        deregister.1
    );
}

// spec: PGDA#removing-a-mapping
#[test]
fn a_mapping_cannot_be_removed_while_whether_the_cluster_holds_the_database_is_unknown() {
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    map(&oi, "main").unwrap();

    let refused = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap_err();

    // A check that could not be made is not the request being at fault.
    assert_eq!(refused.0, "internal");
    assert!(
        refused.1.contains("could not be determined"),
        "{}",
        refused.1
    );
    assert!(refused.1.contains("holding"), "{}", refused.1);
    assert_eq!(listed(&oi)[0]["cluster"], "main");
}

// spec: PGM#unmapping-a-database
// spec: PGDA#removing-a-mapping
#[cfg(unix)]
#[test]
fn a_database_the_cluster_does_not_hold_is_unmapped_with_nothing_to_hold() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    serve(&oi, "main", &server);
    map(&oi, "main").unwrap();

    let result = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap();

    assert_eq!(
        result,
        json!({ "unmapped": true, "held_database_id": null })
    );
    assert_eq!(listed(&oi)[0]["cluster"], Value::Null);
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, OiEvent::PostgresDatabaseUnmapped { .. }))
    );
    let again = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap_err();
    assert_eq!(again.0, "not_found");
}

// spec: PGDA#removing-a-mapping
#[test]
fn a_database_is_not_unmapped_or_remapped_while_a_pod_that_mounts_it_runs() {
    use std::sync::Arc;

    use crate::system::{
        stub::StubContainerRuntime,
        types::{APP_LABEL, POSTGRES_DATABASES_LABEL},
    };

    let containers = Arc::new(StubContainerRuntime::new(
        tempfile::tempdir().unwrap().keep().join("vols"),
    ));
    let oi = TestOi::with_container_runtime(containers.clone());
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    cluster(&oi, "other");
    map(&oi, "main").unwrap();
    // A pod nothing in the definition names, as an action starts, and one that
    // mounts another database whose name merely begins the same.
    containers.seed_container(
        "shop-action-1",
        &[(APP_LABEL, "shop"), (POSTGRES_DATABASES_LABEL, "orders")],
    );
    containers.seed_container(
        "shop-other-1",
        &[
            (APP_LABEL, "shop"),
            (POSTGRES_DATABASES_LABEL, "orders-old,reports"),
        ],
    );

    let unmap = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap_err();
    let remap = oi
        .call(
            "/postgres/databases/remap",
            json!({ "app": "shop", "database": "orders", "cluster": "other" }),
        )
        .unwrap_err();

    for refused in [unmap, remap] {
        assert_eq!(refused.0, "requirements_invalid");
        assert!(
            refused.1.contains("shop-action-1") && refused.1.contains("is running"),
            "{}",
            refused.1
        );
    }
    assert_eq!(listed(&oi)[0]["cluster"], "main");
}

// spec: PGDA#removing-a-mapping
// spec: PGDA#remapping
#[cfg(unix)]
#[test]
fn a_database_the_cluster_holds_cannot_be_unmapped_or_remapped_until_holding_exists() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    cluster(&oi, "other");
    serve(&oi, "main", &server);
    serve(&oi, "other", &server);
    map(&oi, "main").unwrap();
    let dbname = listed(&oi)[0]["dbname"].as_str().unwrap().to_owned();
    oi.block_on(async {
        crate::runtime::postgres::admin::Session::connect(&server.sockets(), "postgres")
            .await
            .unwrap()
            .create_role(
                &dbname,
                crate::runtime::postgres::admin::RoleAttributes::APP,
                "x",
            )
            .await
            .unwrap();
        crate::runtime::postgres::admin::Session::connect(&server.sockets(), "postgres")
            .await
            .unwrap()
            .create_database(&dbname, &dbname)
            .await
            .unwrap();
    });

    let unmap = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap_err();
    let remap = oi
        .call(
            "/postgres/databases/remap",
            json!({ "app": "shop", "database": "orders", "cluster": "other" }),
        )
        .unwrap_err();

    for refused in [&unmap, &remap] {
        assert_eq!(refused.0, "requirements_invalid");
        assert!(refused.1.contains("holding"), "{}", refused.1);
    }
    assert_eq!(listed(&oi)[0]["cluster"], "main");
}

// spec: PGDA#removing-a-mapping
// spec: PGDA#held-databases
#[cfg(unix)]
#[test]
fn a_role_the_cluster_holds_without_the_database_is_not_unmapped_from_under_it() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    serve(&oi, "main", &server);
    map(&oi, "main").unwrap();
    // A pass records and creates the roles before the database, so this is
    // where one that stopped between the two leaves the cluster.
    let owner = listed(&oi)[0]["dbname"].as_str().unwrap().to_owned();
    oi.block_on(async {
        crate::runtime::postgres::admin::Session::connect(&server.sockets(), "postgres")
            .await
            .unwrap()
            .create_role(
                &owner,
                crate::runtime::postgres::admin::RoleAttributes::APP,
                "x",
            )
            .await
            .unwrap();
    });

    let refused = oi
        .call(
            "/postgres/databases/unmap",
            json!({ "app": "shop", "database": "orders" }),
        )
        .unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(
        refused.1.contains(&owner) && refused.1.contains("holding"),
        "{}",
        refused.1
    );
    // The mapping stands, so the pass can finish what it started rather than
    // the roles being left with nothing claiming them.
    assert_eq!(listed(&oi)[0]["cluster"], "main");
}

// spec: PGDA#adoption-of-placed-databases
#[cfg(unix)]
#[test]
fn an_adoption_needs_the_database_the_cluster_holds_under_the_recorded_name() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    app_with(&oi, r#"app.postgres("orders");"#);
    cluster(&oi, "main");
    serve(&oi, "main", &server);
    let adopt = || {
        oi.call(
            "/postgres/databases/map",
            json!({ "app": "shop", "database": "orders", "cluster": "main", "adopt": true }),
        )
    };

    let refused = adopt().unwrap_err();
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("nothing to adopt"), "{}", refused.1);
    assert_eq!(listed(&oi)[0]["cluster"], Value::Null);

    let dbname = listed(&oi)[0]["dbname"].as_str().unwrap().to_owned();
    oi.block_on(async {
        let admin =
            crate::runtime::postgres::admin::Session::connect(&server.sockets(), "postgres")
                .await
                .unwrap();
        admin
            .create_role(
                "placed_owner",
                crate::runtime::postgres::admin::RoleAttributes::APP,
                "x",
            )
            .await
            .unwrap();
        admin
            .create_database(&dbname, "placed_owner")
            .await
            .unwrap();
    });
    assert_eq!(adopt().unwrap(), json!({ "mapped": true }));

    assert_eq!(listed(&oi)[0]["cluster"], "main");
    oi.block_on(async {
        let admin =
            crate::runtime::postgres::admin::Session::connect(&server.sockets(), "postgres")
                .await
                .unwrap();
        let owner = admin.database_owner(&dbname).await.unwrap().unwrap();
        assert_ne!(
            owner, "placed_owner",
            "the database is taken over by its own owner role"
        );
    });
}

const IMAGE: &str = "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie";

#[cfg(unix)]
fn settings(oi: &TestOi, params: Value) -> Result<Value, (String, String)> {
    oi.call("/postgres/clusters/settings", params)
}

// spec: PGCL#overrides
#[cfg(unix)]
#[test]
fn an_override_of_max_connections_below_the_mapped_minimums_is_refused() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": IMAGE }),
    )
    .expect("the cluster is created");
    serve(&oi, "main", &server);
    app_with(&oi, r#"app.postgres("orders").connections(30, 50);"#);
    map(&oi, "main").unwrap();
    let lowest = crate::runtime::postgres::tuning::lowest_max_connections(
        crate::runtime::postgres::tuning::Connections {
            minimum: 30,
            maximum: 50,
        },
    );

    let refused = settings(
        &oi,
        json!({ "name": "main", "set": { "max_connections": (lowest - 1).to_string() } }),
    )
    .unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains(&lowest.to_string()), "{}", refused.1);
    let accepted = settings(
        &oi,
        json!({ "name": "main", "set": { "max_connections": lowest.to_string() } }),
    );
    assert!(accepted.is_ok(), "{accepted:?}");
}

// spec: PGCL#resource-parts
// spec: FLT#app-faults
#[test]
fn a_host_that_shrinks_below_a_clusters_minimums_files_the_fault_until_it_can_sustain_them() {
    use crate::runtime::postgres::{tuner, tuning::HostResources};

    const GIB: u64 = 1 << 30;
    let oi = TestOi::new();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": IMAGE }),
    )
    .expect("the cluster is created");
    app_with(&oi, r#"app.postgres("orders").connections(200, 200);"#);
    map(&oi, "main").unwrap();
    let key = PostgresClusterName::new("main").unwrap().key();
    let apply = |host: HostResources| {
        oi.block_on(oi.state.driver.postgres_tuner.apply_for(
            host,
            &oi.state.db,
            &oi.state.driver.volume_store,
        ))
        .expect("applies")
    };
    let held = |key: &seedling_protocol::names::AppName| {
        let key = key.clone();
        oi.state
            .db
            .call(move |db| crate::runtime::faults::list_active_faults(db, Some(&key)).unwrap())
            .into_iter()
            .filter(|f| f.kind == tuner::SHORT_FAULT)
            .count()
    };

    apply(HostResources {
        memory: 64 * GIB,
        processors: 16,
    });
    assert_eq!(held(&key), 0, "a host that sustains them holds nothing");

    apply(HostResources {
        memory: GIB,
        processors: 1,
    });
    assert_eq!(held(&key), 1, "the shrunken host cannot sustain them");

    apply(HostResources {
        memory: 64 * GIB,
        processors: 16,
    });
    assert_eq!(held(&key), 0, "the fault clears once they can be sustained");

    apply(HostResources {
        memory: GIB,
        processors: 1,
    });
    assert_eq!(held(&key), 1);
    oi.state.db.call(|db| {
        crate::runtime::postgres::mappings::remove(
            db,
            &seedling_protocol::names::AppName::new("shop").unwrap(),
            "orders",
        )
        .unwrap()
    });
    apply(HostResources {
        memory: GIB,
        processors: 1,
    });
    assert_eq!(held(&key), 0, "a cluster with nothing mapped is not short");
}
