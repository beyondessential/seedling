use std::collections::BTreeMap;
use std::sync::Arc;

use seedling_protocol::names::AppName;
use serde_json::json;

use crate::oi::test_support::{MINIMAL_SCRIPT, TestOi};
use crate::runtime::postgres::{
    databases,
    names::{Allocation, Key},
};

/// A definition declaring the Postgres database `orders`, whose owner role
/// and `reporting` role a deployment's environment reads.
const ORDERS_SCRIPT: &str = r#"
    let db = app.postgres("orders");
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .env("DATABASE_URL", db.url())
        .env("REPORTING_URL", db.role("reporting").url());
"#;

/// What the runtime has recorded for `app`.
fn recorded(oi: &TestOi, app: &str) -> BTreeMap<Key, Allocation> {
    let (app, cipher) = (
        AppName::new(app).expect("a valid app name"),
        Arc::clone(&oi.state.cipher),
    );
    oi.state
        .db
        .call(move |db| databases::recorded(db, &cipher, &app))
        .expect("the records read")
}

// spec: PGDA#allocation
#[test]
fn registration_records_the_names_its_evaluation_proposed() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the app registers");

    let records = recorded(&oi, "shop");
    let owner = &records[&Key::database("orders")];
    let reporting = &records[&Key::role("orders", "reporting")];
    assert_eq!(owner.dbname, "shop_orders");
    assert_eq!(owner.role_name, "shop_orders");
    assert_eq!(reporting.dbname, "shop_orders");
    assert_eq!(reporting.role_name, "shop_orders_reporting");
    assert_ne!(owner.password, reporting.password);
}

// spec: PGDA#allocation
#[test]
fn an_update_keeps_the_recorded_names_and_records_new_ones() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the app registers");
    let before = recorded(&oi, "shop");

    let script = format!(r#"{ORDERS_SCRIPT} app.postgres("orders").role("etl");"#);
    oi.call("/apps/update", json!({ "app": "shop", "script": script }))
        .expect("the update applies");

    let after = recorded(&oi, "shop");
    for (key, allocation) in &before {
        assert_eq!(&after[key], allocation, "{key:?} kept its record");
    }
    assert_eq!(
        after[&Key::role("orders", "etl")].role_name,
        "shop_orders_etl"
    );
}

// spec: PGDA#allocation
#[test]
fn records_outlive_a_definition_that_stops_declaring_the_database() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the app registers");
    let before = recorded(&oi, "shop");

    oi.call(
        "/apps/update",
        json!({ "app": "shop", "script": MINIMAL_SCRIPT }),
    )
    .expect("the update applies");
    assert_eq!(recorded(&oi, "shop"), before);

    oi.call(
        "/apps/update",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the update applies");
    assert_eq!(recorded(&oi, "shop"), before);
}

// spec: PGDA#allocation
#[test]
fn a_plan_discards_its_proposals() {
    let oi = TestOi::with_app("shop");
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "shop", "proposed_script": ORDERS_SCRIPT }),
        )
        .expect("the plan runs");
    assert_eq!(plan["errors"], json!([]));
    assert!(recorded(&oi, "shop").is_empty());
}

// spec: PGDA#allocation
#[test]
fn a_parameter_change_records_what_its_evaluation_proposed() {
    let oi = TestOi::new();
    let script = r#"
        let mode = app.param("mode").required(false);
        app.deployment("web").image("docker.io/library/nginx:1.29");
        if mode.is_set() && mode.value() == "with-db" {
            app.postgres("orders");
        }
    "#;
    oi.call("/apps/create", json!({ "app": "shop", "script": script }))
        .expect("the app registers");
    assert!(recorded(&oi, "shop").is_empty());

    oi.call(
        "/apps/params/set",
        json!({ "app": "shop", "params": { "mode": "with-db" } }),
    )
    .expect("the change applies");
    assert_eq!(
        recorded(&oi, "shop")[&Key::database("orders")].dbname,
        "shop_orders"
    );
}

// spec: PGDA#allocation
#[test]
fn a_name_another_app_holds_is_suffixed() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the first app registers");
    // `shop` with database `orders-xyz` and `shop-orders` with database
    // `xyz` build the same names.
    let script = r#"app.postgres("xyz");"#;
    oi.call(
        "/apps/create",
        json!({ "app": "shop-orders", "script": script }),
    )
    .expect("the second app registers");
    let records = recorded(&oi, "shop-orders");
    let owner = &records[&Key::database("xyz")];
    assert_eq!(owner.dbname, "shop_orders_xyz");

    let script = r#"app.postgres("orders-xyz");"#;
    oi.call("/apps/update", json!({ "app": "shop", "script": script }))
        .expect("the update applies");
    let records = recorded(&oi, "shop");
    assert_eq!(
        records[&Key::database("orders-xyz")].dbname,
        "shop_orders_xyz_2"
    );
}

// spec: PGDA#allocation
#[test]
fn deregistration_discards_the_apps_records() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the app registers");
    oi.call("/apps/remove", json!({ "app": "shop" }))
        .expect("the app is removed");
    assert!(recorded(&oi, "shop").is_empty());
}

// spec: SEC#matching
#[test]
fn a_recorded_password_is_sensitive_after_its_role_is_no_longer_declared() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": ORDERS_SCRIPT }),
    )
    .expect("the app registers");
    let password = recorded(&oi, "shop")[&Key::role("orders", "reporting")]
        .password
        .clone();
    oi.call(
        "/apps/update",
        json!({ "app": "shop", "script": MINIMAL_SCRIPT }),
    )
    .expect("the update applies");

    let (app, cipher) = (AppName::new("shop").unwrap(), Arc::clone(&oi.state.cipher));
    let def = oi
        .state
        .registry
        .read()
        .get("shop")
        .expect("registered")
        .app
        .def
        .load_full();
    let sensitive = oi
        .state
        .db
        .call(move |db| {
            crate::runtime::apps::sensitive_values(db, &cipher, &app, &def, &BTreeMap::new())
        })
        .expect("the sensitive values read");
    let message = format!("connecting with {password}");
    assert!(!sensitive.mask(&message).contains(&password));
}
