#![cfg(unix)]

use serde_json::{Value, json};

use crate::{
    runtime::postgres::held::{self, State},
    system::reconcile::rig::{Rig, SCRIPT},
};

macro_rules! rig {
    ($($cluster:literal),*) => {
        match Rig::start(&[$($cluster),*]) {
            Some(rig) => rig,
            None => return,
        }
    };
}

fn roles(of: &[(&str, bool)]) -> Vec<(String, bool)> {
    of.iter()
        .map(|(name, on)| ((*name).to_owned(), *on))
        .collect()
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events.iter().map(|e| e["type"].as_str().unwrap()).collect()
}

// spec: PGDA#held-databases
// spec: PGDA#removing-a-mapping
// spec: PGM#unmapping-a-database
// spec: EVT#postgres-events
#[test]
fn unmapping_sets_the_database_aside_with_its_data_and_its_roles_unable_to_log_in() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    // The runtime's own session holds nothing up.
    let connected = rig.session("main", "shop_orders");
    rig.events();

    let answer = rig.unmap().expect("unmaps");

    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
    assert_eq!(
        rig.roles("main"),
        roles(&[
            ("shop_orders_held_1", false),
            ("shop_orders_reporting_held_1", false)
        ])
    );
    assert_eq!(
        rig.note("main", "shop_orders_held_1").as_deref(),
        Some("here")
    );
    assert!(
        rig.oi.block_on(connected.every_role()).is_err(),
        "the session is ended"
    );
    assert_eq!(rig.mapped_to(), None);

    let held = rig.held();
    assert_eq!(held.len(), 1);
    assert_eq!(
        answer,
        json!({ "unmapped": true, "held_database_id": held[0]["id"] })
    );
    assert_eq!(held[0]["cluster"], "main");
    assert_eq!(held[0]["app"], "shop");
    assert_eq!(held[0]["database"], "orders");
    assert_eq!(held[0]["dbname"], "shop_orders_held_1");
    assert_eq!(held[0]["reason"], "Unmapped");
    assert!(
        held[0]["held_at"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .is_ok()
    );
    let clusters = rig.call("/postgres/clusters/list", json!({})).unwrap();
    assert_eq!(clusters[0]["held_databases"], 1);
    assert_eq!(clusters[0]["databases"], 0);

    let events = rig.events();
    assert_eq!(
        kinds(&events),
        ["PostgresDatabaseHeld", "PostgresDatabaseUnmapped"]
    );
    for event in &events {
        assert_eq!(event["held_database_id"], held[0]["id"]);
        assert!(event["actor"].is_object(), "{event}");
    }
    assert_eq!(events[0]["description"], "Unmapped");
}

// spec: PGDA#held-databases
#[test]
fn a_database_mapped_again_after_a_hold_is_new_and_a_second_hold_stands_beside_the_first() {
    let rig = rig!("main");
    rig.shop_on("main");
    rig.unmap().expect("unmaps");

    rig.map("shop", "main", json!({})).expect("maps");
    rig.make_ready();
    assert_eq!(
        rig.listed()["dbname"],
        "shop_orders",
        "its names are unchanged"
    );
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
    assert_eq!(rig.note("main", "shop_orders"), None, "it starts empty");

    rig.unmap().expect("unmaps");
    assert_eq!(
        rig.databases("main"),
        ["shop_orders_held_1", "shop_orders_held_2"]
    );
    let held = rig.held();
    assert_eq!(held.len(), 2);
    assert_ne!(held[0]["id"], held[1]["id"]);
}

// spec: PGDA#held-databases
#[test]
fn a_held_name_the_cluster_already_has_is_passed_over() {
    let rig = rig!("main");
    rig.shop_on("main");
    rig.sql("main", "postgres", "CREATE ROLE shop_orders_held_1");
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders_held_1");

    rig.unmap().expect("unmaps");

    assert_eq!(rig.held()[0]["dbname"], "shop_orders_held_2");
    assert_eq!(
        rig.databases("main"),
        ["shop_orders_held_1", "shop_orders_held_2"]
    );
}

// spec: PGDA#removing-a-mapping
#[test]
fn a_database_an_operator_placed_and_nobody_adopted_is_left_alone_by_an_unmapping() {
    let rig = rig!("main");
    rig.app("shop", SCRIPT);
    rig.map("shop", "main", json!({})).expect("maps");
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");
    rig.make_ready();

    let answer = rig.unmap().expect("unmaps");

    assert_eq!(answer["held_database_id"], Value::Null);
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert!(rig.held().is_empty());
}

// spec: PGDA#held-databases
#[test]
fn roles_left_without_their_database_are_dropped_by_an_unmapping() {
    let rig = rig!("main");
    rig.shop_on("main");
    rig.sql("main", "postgres", "DROP DATABASE shop_orders WITH (FORCE)");
    rig.sql(
        "main",
        "postgres",
        "CREATE DATABASE other OWNER shop_orders_reporting",
    );

    let refused = rig.unmap().unwrap_err();
    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("database other"), "{}", refused.1);
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));

    rig.sql("main", "postgres", "DROP DATABASE other");
    let answer = rig.unmap().expect("unmaps");
    assert_eq!(answer["held_database_id"], Value::Null);
    assert!(rig.roles("main").is_empty(), "{:?}", rig.roles("main"));
    assert_eq!(rig.mapped_to(), None);
}

// spec: PGDA#held-databases
#[test]
fn a_hold_fails_while_its_cluster_is_not_running_and_leaves_the_mapping() {
    let rig = rig!("main");
    rig.shop_on("main");
    rig.stop("main");

    let refused = rig.unmap().unwrap_err();

    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("not running"), "{}", refused.1);
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert!(rig.records().is_empty());
}

// spec: PGDA#held-databases
#[test]
fn a_renaming_the_cluster_refuses_leaves_everything_as_it_was() {
    let mut rig = rig!("main", "other");
    rig.shop_on("main");
    // A transaction prepared in the database keeps it from being renamed, and
    // outlasts the session that prepared it.
    rig.sql(
        "main",
        "shop_orders",
        "BEGIN; CREATE TABLE pending (id int); PREPARE TRANSACTION 'pending'",
    );
    rig.events();

    let refused = rig.unmap().unwrap_err();

    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("nothing has changed"), "{}", refused.1);
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert_eq!(
        rig.roles("main"),
        roles(&[("shop_orders", true), ("shop_orders_reporting", true)])
    );
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert!(rig.records().is_empty());
    assert!(rig.events().is_empty());
    rig.make_ready();
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());

    // A remapping needs the same hold.
    rig.sql("other", "postgres", "CREATE DATABASE shop_orders");
    let refused = rig.remap("other").unwrap_err();
    assert_eq!(refused.0, "internal");
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert!(rig.roles("other").is_empty(), "the target is untouched");
    let target = rig.session("other", "postgres");
    assert_eq!(
        rig.oi.block_on(target.database_owner("shop_orders")),
        Ok(Some("postgres".to_owned()))
    );
}

// spec: PGDA#remapping
// spec: PGM#remapping-a-database
// spec: EVT#postgres-events
#[test]
fn remapping_adopts_the_targets_database_and_holds_the_previous_one() {
    let mut rig = rig!("main", "other");
    rig.shop_on("main");
    rig.sql("other", "postgres", "CREATE DATABASE shop_orders");
    rig.events();

    let answer = rig.remap("other").expect("remaps");

    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
    assert_eq!(rig.mapped_to().as_deref(), Some("other"));
    let held = rig.held();
    assert_eq!(held[0]["cluster"], "main");
    assert_eq!(held[0]["reason"], "Remapped to other");
    assert_eq!(
        answer,
        json!({ "remapped": true, "held_database_id": held[0]["id"] })
    );
    let events = rig.events();
    assert_eq!(
        kinds(&events),
        ["PostgresDatabaseHeld", "PostgresDatabaseRemapped"]
    );
    assert_eq!(events[1]["held_database_id"], held[0]["id"]);
    assert_eq!(events[1]["previous_cluster"], "main");
    assert_eq!(events[1]["cluster"], "other");
    rig.make_ready();
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
    assert_eq!(rig.databases("other"), ["shop_orders"]);
}

// spec: PGDA#mappings
#[test]
fn a_remapping_the_target_cannot_sustain_touches_neither_cluster() {
    let rig = rig!("main", "other");
    rig.shop_on("main");
    rig.sql("other", "postgres", "CREATE DATABASE shop_orders");
    rig.oi.state.db.call(|db| {
        db.conn
            .execute(
                "UPDATE postgres_database_declarations SET connections_min = 1000000, \
                 connections_max = 1000000",
                [],
            )
            .unwrap()
    });

    let refused = rig.remap("other").unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("other"), "{}", refused.1);
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert!(rig.records().is_empty());
}

// spec: TRD#deregistration
// spec: PGDA#held-databases
#[test]
fn removing_an_app_holds_what_it_still_has_and_a_later_app_of_its_name_can_restore_it() {
    let mut rig = rig!("main");
    // Not installed, with a database adopted since: what an uninstall has
    // nothing left to do about.
    rig.call("/apps/create", json!({ "app": "shop", "script": SCRIPT }))
        .unwrap();
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");
    rig.sql(
        "main",
        "shop_orders",
        "CREATE TABLE kept (note text); INSERT INTO kept VALUES ('placed')",
    );
    rig.map("shop", "main", json!({ "adopt": true }))
        .expect("adopts");
    rig.events();

    rig.call("/apps/remove", json!({ "app": "shop" }))
        .expect("removes");

    let held = rig.held();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["app"], "shop");
    assert_eq!(held[0]["reason"], "App removed");
    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
    assert_eq!(rig.mapped_to(), None);
    assert_eq!(
        kinds(&rig.events()),
        ["PostgresDatabaseHeld", "PostgresDatabaseUnmapped"]
    );
    rig.oi.state.db.call(|db| {
        for table in ["names", "objects", "mappings", "declarations"] {
            let left: i64 = db
                .conn
                .query_row(
                    &format!("SELECT count(*) FROM postgres_database_{table}"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(left, 0, "{table}");
        }
    });

    // Another app of the same name, whose definition has since gained a role
    // and lost one.
    rig.app("shop", r#"app.postgres("orders").role("etl");"#);
    let id = held[0]["id"].clone();
    rig.map("shop", "main", json!({ "held_database_id": id }))
        .expect("restores");

    assert_eq!(rig.note("main", "shop_orders").as_deref(), Some("placed"));
    assert_eq!(
        rig.roles("main"),
        roles(&[
            ("shop_orders", true),
            ("shop_orders_etl", true),
            ("shop_orders_reporting", false),
        ]),
        "the role it no longer declares is kept and cannot log in"
    );
    assert!(rig.held().is_empty() && rig.records().is_empty());
    let events = rig.events();
    let mapped = events.last().unwrap();
    assert_eq!(mapped["type"], "PostgresDatabaseMapped");
    assert_eq!(mapped["restored"], held[0]["id"]);
    rig.make_ready();
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
}

// spec: TRD#deregistration
#[test]
fn a_removal_whose_second_hold_fails_puts_the_first_back() {
    let rig = rig!("main", "other");
    rig.app(
        "shop",
        r#"app.postgres("orders"); app.postgres("records");"#,
    );
    rig.map("shop", "main", json!({})).unwrap();
    rig.call(
        "/postgres/databases/map",
        json!({ "app": "shop", "database": "records", "cluster": "other" }),
    )
    .unwrap();
    rig.make_ready();
    // Not installed, without the holds an uninstall would have made.
    rig.oi.state.db.call(|db| {
        db.conn
            .execute(
                "UPDATE registered_apps SET installed = 0 WHERE name = 'shop'",
                [],
            )
            .unwrap()
    });
    *rig.oi
        .state
        .registry
        .read()
        .get("shop")
        .unwrap()
        .phase
        .lock() = crate::runtime::AppPhase::NotInstalled;
    rig.stop("other");

    let refused = rig
        .call("/apps/remove", json!({ "app": "shop" }))
        .unwrap_err();

    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("records"), "{}", refused.1);
    assert!(rig.oi.state.registry.read().is_registered("shop"));
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert_eq!(rig.roles("main"), roles(&[("shop_orders", true)]));
    assert!(rig.records().is_empty());

    rig.run("other");
    rig.call("/apps/remove", json!({ "app": "shop" }))
        .expect("removes");
    assert_eq!(rig.held().len(), 2);
}

/// A rig with `shop`'s database held on `main`, and its held id.
fn with_held(clusters: &[&'static str]) -> Option<(Rig, String)> {
    let rig = Rig::start(clusters)?;
    rig.shop_on("main");
    let answer = rig.unmap().expect("unmaps");
    let id = answer["held_database_id"].as_str().unwrap().to_owned();
    Some((rig, id))
}

/// Check that the held database is as an unmapping left it.
fn assert_still_held(rig: &Rig, id: &str) {
    assert_eq!(rig.mapped_to(), None);
    let records = rig.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id.to_string(), id);
    assert_eq!(records[0].state, State::Held);
    assert!(
        rig.databases("main")
            .contains(&"shop_orders_held_1".to_owned())
    );
    assert_eq!(
        rig.note("main", "shop_orders_held_1").as_deref(),
        Some("here")
    );
    let logging_in: Vec<_> = rig
        .roles("main")
        .into_iter()
        .filter(|(name, on)| name.contains("held") && *on)
        .collect();
    assert!(logging_in.is_empty(), "{logging_in:?}");
}

// spec: PGDA#held-databases
// spec: PGM#mapping-a-database
#[test]
fn restoring_brings_the_database_back_under_its_recorded_names_and_passwords() {
    let Some((rig, id)) = with_held(&["main"]) else {
        return;
    };

    let answer = rig.map("shop", "main", json!({ "held_database_id": id }));

    assert_eq!(answer.unwrap(), json!({ "mapped": true }));
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert_eq!(rig.note("main", "shop_orders").as_deref(), Some("here"));
    assert_eq!(
        rig.roles("main"),
        roles(&[("shop_orders", true), ("shop_orders_reporting", true)])
    );
    assert!(rig.held().is_empty());
    let cipher = std::sync::Arc::clone(&rig.oi.state.cipher);
    let names = rig.oi.state.db.call(move |db| {
        crate::runtime::postgres::databases::recorded(db, &cipher, &"shop".parse().unwrap())
            .unwrap()
    });
    let admin = rig.session("main", "postgres");
    for allocation in names.values() {
        assert_eq!(
            rig.oi
                .block_on(admin.password_is(&allocation.role_name, &allocation.password)),
            Ok(Some(true))
        );
    }

    // Mapped by now, so there is nothing to restore into.
    let again = rig
        .map("shop", "main", json!({ "held_database_id": id }))
        .unwrap_err();
    assert_eq!(again.0, "not_found", "the record is gone");
}

// spec: PGM#mapping-a-database
// spec: PGM#requests
// spec: PGDA#held-databases
#[test]
fn a_restore_that_does_not_fit_is_refused_and_changes_nothing() {
    let Some((rig, id)) = with_held(&["main", "other"]) else {
        return;
    };
    rig.app("shop-two", r#"app.postgres("orders");"#);
    let restore = |app: &str, database: &str, cluster: &str, id: &str| {
        rig.call(
            "/postgres/databases/map",
            json!({ "app": app, "database": database, "cluster": cluster, "held_database_id": id }),
        )
        .unwrap_err()
    };
    rig.call(
        "/apps/update",
        json!({ "app": "shop", "script":
            r#"app.postgres("orders").role("reporting"); app.postgres("records");"# }),
    )
    .unwrap();

    for (app, database, cluster) in [
        ("shop-two", "orders", "main"),
        ("shop", "records", "main"),
        ("shop", "orders", "other"),
    ] {
        let refused = restore(app, database, cluster, &id);
        assert_eq!(
            refused.0, "requirements_invalid",
            "{app}/{database} {cluster}"
        );
        assert!(refused.1.contains("does not restore into"), "{}", refused.1);
    }
    let unknown = restore(
        "shop",
        "orders",
        "main",
        "6f0d8e4a-1c2b-4f6e-9a3d-0123456789ab",
    );
    assert_eq!(unknown.0, "not_found");
    for malformed in ["x", &id.replace('-', "")] {
        let refused = restore("shop", "orders", "main", malformed);
        assert_eq!(refused.0, "requirements_invalid", "{malformed}");
    }
    let both = rig
        .map(
            "shop",
            "main",
            json!({ "adopt": true, "held_database_id": id }),
        )
        .unwrap_err();
    assert_eq!(both.0, "requirements_invalid");
    assert_still_held(&rig, &id);

    // Something of an operator's is under a name it is to have.
    rig.sql("main", "postgres", "CREATE ROLE shop_orders_reporting");
    let refused = restore("shop", "orders", "main", &id);
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("shop_orders_reporting"), "{}", refused.1);
    rig.sql(
        "main",
        "postgres",
        "DROP ROLE shop_orders_reporting; CREATE ROLE shop_orders",
    );
    assert!(
        restore("shop", "orders", "main", &id)
            .1
            .contains("a role shop_orders,")
    );
    rig.sql("main", "postgres", "DROP ROLE shop_orders");
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");
    assert!(
        restore("shop", "orders", "main", &id)
            .1
            .contains("a database shop_orders,")
    );
    rig.sql("main", "postgres", "DROP DATABASE shop_orders");
    assert_still_held(&rig, &id);

    // A cluster that cannot take it.
    let update = |script: &str| {
        rig.call("/apps/update", json!({ "app": "shop", "script": script }))
            .unwrap();
    };
    update(r#"app.postgres("orders").min_major(19);"#);
    let refused = restore("shop", "orders", "main", &id);
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("at least 19"), "{}", refused.1);
    update(r#"app.postgres("orders").connections(1000000, 1000000);"#);
    let refused = restore("shop", "orders", "main", &id);
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("1000000"), "{}", refused.1);
    update(r#"app.postgres("orders");"#);
    rig.stop("main");
    assert_eq!(restore("shop", "orders", "main", &id).0, "internal");
    rig.run("main");
    assert_still_held(&rig, &id);

    // One already mapped has no room for it.
    rig.map("shop", "other", json!({})).unwrap();
    let refused = restore("shop", "orders", "main", &id);
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("already has a mapping"), "{}", refused.1);
}

// spec: PGDA#adoption-of-placed-databases
// spec: PGDA#held-databases
#[test]
fn an_extension_the_cluster_does_not_run_refuses_neither_an_adoption_nor_a_restore() {
    let Some((rig, id)) = with_held(&["main"]) else {
        return;
    };
    rig.call(
        "/apps/update",
        json!({ "app": "shop", "script": r#"app.postgres("orders").extension("no_such");"# }),
    )
    .unwrap();

    rig.map("shop", "main", json!({ "held_database_id": id }))
        .expect("restores");
    rig.make_ready();
    let listed = rig.listed();
    assert_eq!(listed["ready"], false);
    assert!(
        listed["not_ready"].as_str().unwrap().contains("no_such"),
        "{listed}"
    );
    assert_eq!(rig.note("main", "shop_orders").as_deref(), Some("here"));

    rig.unmap().expect("unmaps");
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");
    rig.map("shop", "main", json!({ "adopt": true }))
        .expect("adopts");
    rig.make_ready();
    assert_eq!(rig.listed()["cluster"], "main");
    assert!(
        rig.listed()["not_ready"]
            .as_str()
            .unwrap()
            .contains("no_such")
    );
}

// spec: PGM#held-databases
// spec: PGDA#held-databases
// spec: EVT#postgres-events
#[test]
fn dropping_a_held_database_removes_it_and_its_roles() {
    let Some((mut rig, id)) = with_held(&["main"]) else {
        return;
    };
    let drop_it = |rig: &Rig| rig.call("/postgres/held/drop", json!({ "id": id }));
    rig.events();

    // A cluster that is not running, and a role that owns something the drop
    // would not take with it.
    rig.stop("main");
    assert_eq!(drop_it(&rig).unwrap_err().0, "internal");
    rig.run("main");
    assert_still_held(&rig, &id);
    rig.sql(
        "main",
        "postgres",
        "CREATE DATABASE other OWNER shop_orders_reporting_held_1",
    );
    let refused = drop_it(&rig).unwrap_err();
    assert_eq!(refused.0, "internal");
    assert!(
        refused.1.contains("shop_orders_reporting_held_1") && refused.1.contains("database other"),
        "{}",
        refused.1
    );
    assert_still_held(&rig, &id);
    rig.sql("main", "postgres", "DROP DATABASE other");

    let _connected = rig.session("main", "shop_orders_held_1");
    assert_eq!(drop_it(&rig).unwrap(), json!({ "dropped": true }));

    assert!(rig.databases("main").is_empty());
    assert!(rig.roles("main").is_empty());
    assert!(rig.held().is_empty());
    let events = rig.events();
    assert_eq!(kinds(&events), ["PostgresHeldDatabaseDropped"]);
    assert_eq!(events[0]["held_database_id"], id.as_str());
    assert_eq!(drop_it(&rig).unwrap_err().0, "not_found");
    assert_eq!(
        rig.call("/postgres/held/drop", json!({ "id": "x" }))
            .unwrap_err()
            .0,
        "requirements_invalid"
    );
}

// spec: PGDA#held-databases
#[test]
fn a_held_database_whose_drop_has_begun_is_not_restored() {
    let Some((mut rig, id)) = with_held(&["main"]) else {
        return;
    };
    let recorded = rig.records()[0].id;
    rig.oi.state.db.call(move |db| {
        held::set_state(db, recorded, State::Held, State::Dropping).unwrap();
    });

    let refused = rig
        .map("shop", "main", json!({ "held_database_id": id }))
        .unwrap_err();
    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("being dropped"), "{}", refused.1);

    rig.settle();
    assert!(rig.databases("main").is_empty());
    assert!(rig.records().is_empty());
}

// spec: PGM#held-databases
#[test]
fn a_held_database_that_cannot_be_read_fails_the_listing() {
    let Some((rig, _)) = with_held(&["main"]) else {
        return;
    };
    rig.oi.state.db.call(|db| {
        db.conn
            .execute(
                "UPDATE postgres_held_databases SET cause = 'nothing known'",
                [],
            )
            .unwrap()
    });
    let refused = rig.call("/postgres/held/list", json!({})).unwrap_err();
    assert_eq!(refused.0, "internal");
}
