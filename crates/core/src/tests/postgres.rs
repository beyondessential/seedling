use super::*;
use defs::postgres::{DEFAULT_CONNECTIONS, DEFAULT_MIN_MAJOR, DEFAULT_PORT, PostgresDatabase};
use defs::resource::{Resource, ResourceKind};

/// The Postgres database `name` the script declared.
fn database(app: &defs::app::App, name: &str) -> PostgresDatabase {
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::PostgresDatabase && *id.name == name)
        .unwrap_or_else(|| panic!("no Postgres database named '{name}' was declared"));
    match &def.resources[id] {
        Resource::PostgresDatabase(db) => db.clone(),
        other => panic!("expected a Postgres database, got {other:?}"),
    }
}

// spec: PGDB#declaration
#[test]
fn a_named_database_is_declared() {
    let app = run_test_script_app(r#"app.postgres("orders");"#);
    let db = database(&app, "orders");
    let def = db.def.lock();
    assert_eq!(def.min_major, DEFAULT_MIN_MAJOR);
    assert_eq!(def.port, DEFAULT_PORT);
    assert_eq!(def.connections, DEFAULT_CONNECTIONS);
    assert!(def.extensions.is_empty());
    assert!(def.roles.is_empty());
}

// spec: PGDB#declaration
#[test]
fn declaring_the_same_name_twice_gives_one_database() {
    let app = run_test_script_app(
        r#"
        app.postgres("orders").port(5500);
        app.postgres("orders").description("the orders database");
    "#,
    );
    let db = database(&app, "orders");
    let def = db.def.lock();
    assert_eq!(def.port.get(), 5500);
    assert_eq!(def.description.as_deref(), Some("the orders database"));
}

// spec: PGDB#builder-methods
#[test]
fn min_major_takes_eighteen_or_later() {
    let app = run_test_script_app(r#"app.postgres("orders").min_major(19);"#);
    assert_eq!(database(&app, "orders").def.lock().min_major, 19);

    let err = run_test_script_err(r#"app.postgres("orders").min_major(17);"#).to_string();
    assert!(err.contains("major"), "got: {err}");
}

// spec: PGDB#builder-methods
#[test]
fn min_major_called_again_replaces_the_earlier_requirement() {
    let app = run_test_script_app(r#"app.postgres("orders").min_major(19).min_major(18);"#);
    assert_eq!(database(&app, "orders").def.lock().min_major, 18);
}

// spec: PGDB#builder-methods
#[test]
fn extensions_are_declared_once_each() {
    let app = run_test_script_app(
        r#"app.postgres("orders").extension("vector").extension("postgis").extension("vector");"#,
    );
    let db = database(&app, "orders");
    let def = db.def.lock();
    assert_eq!(
        def.extensions.iter().cloned().collect::<Vec<_>>(),
        vec!["postgis".to_owned(), "vector".to_owned()]
    );
}

// spec: PGDB#builder-methods
#[test]
fn an_extension_name_outside_the_rules_throws() {
    for name in ["", "Vector", "pg vector", "pg.vector"] {
        let script = format!(r#"app.postgres("orders").extension("{name}");"#);
        let err = run_test_script_err(&script).to_string();
        assert!(err.contains("extension name"), "for {name:?}, got: {err}");
    }
}

// spec: PGDB#builder-methods
#[test]
fn connections_take_a_minimum_and_a_maximum() {
    let app = run_test_script_app(r#"app.postgres("orders").connections(5, 50);"#);
    let db = database(&app, "orders");
    let connections = db.def.lock().connections;
    assert_eq!(connections.min, 5);
    assert_eq!(connections.max, 50);
}

// spec: PGDB#builder-methods
#[test]
fn connections_called_again_replace_the_earlier_bounds() {
    let app =
        run_test_script_app(r#"app.postgres("orders").connections(5, 50).connections(2, 4);"#);
    let connections = database(&app, "orders").def.lock().connections;
    assert_eq!(connections.min, 2);
    assert_eq!(connections.max, 4);
}

// spec: PGDB#builder-methods
#[test]
fn connections_refuse_a_minimum_above_the_maximum_and_values_below_one() {
    let err = run_test_script_err(r#"app.postgres("orders").connections(10, 5);"#).to_string();
    assert!(err.contains("no greater than"), "got: {err}");

    let err = run_test_script_err(r#"app.postgres("orders").connections(0, 5);"#).to_string();
    assert!(err.contains("`min`"), "got: {err}");

    let err = run_test_script_err(r#"app.postgres("orders").connections(1, 0);"#).to_string();
    assert!(err.contains("`max`"), "got: {err}");
}

// spec: PGDB#builder-methods
#[test]
fn a_database_that_declares_no_connections_takes_one_and_twenty() {
    let app = run_test_script_app(r#"app.postgres("orders");"#);
    let connections = database(&app, "orders").def.lock().connections;
    assert_eq!(connections.min, 1);
    assert_eq!(connections.max, 20);
}

// spec: PGDB#builder-methods
#[test]
fn the_port_defaults_to_5432_and_follows_the_port_rules() {
    let app = run_test_script_app(r#"app.postgres("orders");"#);
    assert_eq!(database(&app, "orders").def.lock().port.get(), 5432);

    let app = run_test_script_app(r#"app.postgres("orders").port(6000);"#);
    assert_eq!(database(&app, "orders").def.lock().port.get(), 6000);

    let err = run_test_script_err(r#"app.postgres("orders").port(0);"#).to_string();
    assert!(err.contains("port"), "got: {err}");
}

// spec: PGDB#roles
#[test]
fn additional_roles_are_declared_by_name() {
    let app = run_test_script_app(
        r#"
        let db = app.postgres("orders");
        db.role("reporting");
        db.role("reporting");
        db.role("etl");
    "#,
    );
    let db = database(&app, "orders");
    let def = db.def.lock();
    assert_eq!(
        def.roles.iter().cloned().collect::<Vec<_>>(),
        vec!["etl".to_owned(), "reporting".to_owned()]
    );
}

// spec: PGDB#connection-details
#[test]
fn the_host_is_the_mount_host_and_the_port_is_the_databases() {
    let app = run_test_script_app(
        r#"
        let db = app.postgres("orders").port(6000);
        app.volume("out").write("/host", db.host());
        app.volume("out").write("/port", `${db.port()}`);
    "#,
    );
    let writes = volume_writes(&app, "out");
    assert_eq!(writes["host"], "localmount");
    assert_eq!(writes["port"], "6000");
}

// spec: PGDB#connection-details
#[test]
fn a_role_url_names_the_role_the_mount_host_and_the_database() {
    let app = run_test_script_app(
        r#"
        let db = app.postgres("orders").port(6000);
        app.volume("out").write("/url", db.url());
        app.volume("out").write("/owner", db.owner().name());
        app.volume("out").write("/dbname", db.dbname());
    "#,
    );
    let writes = volume_writes(&app, "out");
    let url = &writes["url"];
    assert!(url.starts_with("postgresql://"), "got: {url}");
    assert!(
        url.contains(&format!("@localmount:6000/{}", writes["dbname"])),
        "got: {url}"
    );
    assert!(
        url.contains(&format!("//{}:", writes["owner"])),
        "got: {url}"
    );
}

// spec: PGDB#connection-details
#[test]
fn an_evaluation_with_no_host_gives_placeholders_of_the_same_form() {
    let app = run_test_script_app(
        r#"
        let db = app.postgres("orders");
        app.volume("out").write("/dbname", db.dbname());
        app.volume("out").write("/role", db.role("reporting").name());
    "#,
    );
    let writes = volume_writes(&app, "out");
    assert_eq!(writes["dbname"], "app_orders");
    assert_eq!(writes["role"], "app_orders_reporting");
}

/// The declared writes of volume `name`, as text.
fn volume_writes(app: &defs::app::App, name: &str) -> std::collections::BTreeMap<String, String> {
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && *id.name == name)
        .expect("the volume was declared");
    let Resource::Volume(volume) = &def.resources[id] else {
        panic!("expected a volume");
    };
    let writes = volume.def.lock().writes.clone();
    writes
        .into_iter()
        .map(|(path, bytes)| {
            (
                path.trim_start_matches('/').to_owned(),
                String::from_utf8_lossy(bytes.as_ref()).into_owned(),
            )
        })
        .collect()
}

// spec: PGDB#mounting
#[test]
fn a_mount_is_reached_at_the_port_the_database_is_left_with() {
    let app = run_test_script_app(
        r#"
        let db = app.postgres("orders");
        app.deployment("web").image("docker.io/library/nginx:1.29").mount(db);
        db.port(6000);
    "#,
    );
    let def = app.def.load();
    let (_, web) = def
        .resources
        .iter()
        .find(|(id, _)| id.kind == ResourceKind::Deployment && *id.name == "web")
        .expect("the deployment was declared");
    let defs::summary::ResourceSummary::Deployment(summary) = web.summary(&def) else {
        panic!("expected a deployment summary");
    };
    assert_eq!(summary.pod.postgres_mounts, vec!["orders:6000".to_owned()]);
}
