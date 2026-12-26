use super::*;

// spec: PGDA#held-databases
#[test]
fn work_that_fails_is_tried_after_a_minute_then_twice_as_long_up_to_an_hour() {
    let start = Instant::now();
    let mut pace = Pace::new(start);
    assert!(pace.is_due(start, true), "the first attempt is due at once");

    let mut now = start;
    let mut waits = Vec::new();
    for _ in 0..9 {
        pace.failed(now);
        let mut waited = Duration::ZERO;
        while !pace.is_due(now + waited, true) {
            waited += Duration::from_secs(30);
        }
        waits.push(waited.as_secs() / 60);
        now += waited;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
}

// spec: PGDA#held-databases
#[test]
fn work_is_due_as_soon_as_its_cluster_accepts_connections_again() {
    let now = Instant::now();
    let mut pace = Pace::new(now);
    assert!(pace.is_due(now, false), "a failure is what says it is down");
    pace.failed(now);
    assert!(!pace.is_due(now, false));
    assert!(pace.is_due(now, true));
    pace.failed(now);
    assert!(!pace.is_due(now, true), "it has accepted them all along");
}

#[cfg(unix)]
mod uninstall {
    use std::time::Duration;

    use serde_json::json;

    use super::super::rig::{Rig, SCRIPT};
    use crate::runtime::postgres::held::State;

    macro_rules! rig {
        ($($cluster:literal),*) => {
            match Rig::start(&[$($cluster),*]) {
                Some(rig) => rig,
                None => return,
            }
        };
    }

    // spec: TRD#teardown
    // spec: PGDA#held-databases
    #[test]
    fn an_uninstall_holds_the_database_and_a_reinstall_gets_a_new_one() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        rig.events();
        rig.uninstall();

        rig.uninstall_phase();

        assert!(!rig.is_installed_or_uninstalling());
        assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
        assert_eq!(
            rig.mapped_to().as_deref(),
            Some("main"),
            "the mapping stays"
        );
        let held = rig.held();
        assert_eq!(held[0]["reason"], "App uninstalled");
        let events = rig.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["type"], "PostgresDatabaseHeld");
        assert_eq!(events[0]["held_database_id"], held[0]["id"]);
        assert!(
            events[0].get("actor").is_none(),
            "nobody asked for this hold"
        );

        rig.oi.install("shop");
        rig.make_ready();
        assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
        assert_eq!(rig.listed()["dbname"], "shop_orders");
        assert_eq!(rig.note("main", "shop_orders"), None);
        assert_eq!(
            rig.note("main", "shop_orders_held_1").as_deref(),
            Some("here")
        );
    }

    // spec: TRD#teardown
    #[test]
    fn a_database_is_held_only_once_every_instance_is_unscheduled() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        let instance = rig.oi.state.db.call(|db| {
            crate::runtime::history::get_or_create_singleton(
                db,
                &"shop".parse().unwrap(),
                crate::defs::resource::ResourceKind::Deployment,
                Some("web"),
            )
            .unwrap()
        });
        let observe = |rig: &Rig, kind: &'static str| {
            let instance = instance.clone();
            rig.oi.state.db.call(move |db| {
                crate::runtime::history::insert_observation(db, &instance, kind, &json!({}))
                    .unwrap();
            });
        };
        observe(&rig, "container_running");
        rig.uninstall();

        rig.uninstall_phase();
        assert_eq!(rig.databases("main"), ["shop_orders"], "its pod runs");
        assert!(rig.is_installed_or_uninstalling());

        observe(&rig, "container_exited");
        observe(&rig, "container_removed");
        rig.uninstall_phase();
        assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
        assert!(!rig.is_installed_or_uninstalling());
    }

    // spec: TRD#teardown
    #[test]
    fn a_database_the_definition_no_longer_declares_is_held_too() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        let update = |rig: &Rig, script: &str| {
            rig.call("/apps/update", json!({ "app": "shop", "script": script }))
                .unwrap();
        };
        update(&rig, r#"app.param("unused");"#);
        rig.uninstall();

        rig.uninstall_phase();

        assert!(!rig.is_installed_or_uninstalling());
        assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);

        update(&rig, SCRIPT);
        rig.oi.install("shop");
        rig.make_ready();
        assert_eq!(rig.note("main", "shop_orders"), None, "a new database");
    }

    // spec: TRD#teardown
    // spec: PGDA#held-databases
    // spec: FLT#app-faults
    #[test]
    fn an_uninstall_waits_for_a_cluster_that_is_down_and_holds_the_others_once() {
        let mut rig = rig!("main", "other");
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
        rig.stop("other");
        rig.uninstall();

        for _ in 0..3 {
            rig.uninstall_phase();
        }

        assert!(rig.is_installed_or_uninstalling());
        assert_eq!(rig.databases("main"), ["shop_orders_held_1"], "held once");
        let faults = rig.hold_faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].0, "records");
        assert!(
            faults[0].1.contains("cluster other is not running"),
            "{faults:?}"
        );
        assert!(rig.records().iter().all(|held| held.state == State::Held));

        // The restart takes the pace of the retries with it, and none of what
        // is left to do.
        rig.restart_runtime();
        rig.uninstall_phase();
        assert!(rig.is_installed_or_uninstalling());
        assert_eq!(rig.hold_faults().len(), 1);

        rig.run("other");
        rig.uninstall_phase();
        assert!(
            !rig.is_installed_or_uninstalling(),
            "it is tried as soon as the cluster runs, whatever the back-off"
        );
        assert!(rig.hold_faults().is_empty());
        assert_eq!(rig.held().len(), 2);
    }

    // spec: PGDA#held-databases
    #[test]
    fn a_hold_the_cluster_refuses_waits_out_its_back_off() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        rig.sql(
            "main",
            "shop_orders",
            "BEGIN; CREATE TABLE pending (id int); PREPARE TRANSACTION 'pending'",
        );
        rig.uninstall();
        rig.uninstall_phase();
        assert_eq!(rig.hold_faults().len(), 1);
        assert!(rig.records().is_empty(), "the failed hold is undone");
        rig.sql("main", "shop_orders", "ROLLBACK PREPARED 'pending'");

        rig.uninstall_phase();
        assert!(
            rig.is_installed_or_uninstalling(),
            "a minute has not passed"
        );

        for pace in rig.reconciler.paces.uninstalls.values_mut() {
            pace.due = std::time::Instant::now();
        }
        rig.uninstall_phase();
        assert!(!rig.is_installed_or_uninstalling());
        assert!(rig.hold_faults().is_empty());
    }

    // spec: TRD#teardown
    // spec: PGDA#held-databases
    #[test]
    fn a_completion_that_fails_after_the_hold_does_not_hold_again() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        rig.oi.state.db.call(|db| {
            db.conn
                .execute_batch(
                    "INSERT INTO faults (id, app, kind, timestamp, description, subject) VALUES \
                     ('f', 'shop', 'crash_loop', '2026-12-20T00:00:00Z', 'a fault', 'x'); \
                     CREATE TRIGGER refuse BEFORE UPDATE ON faults \
                     BEGIN SELECT RAISE(ABORT, 'refused'); END",
                )
                .unwrap()
        });
        rig.uninstall();

        rig.uninstall_phase();
        assert!(rig.is_installed_or_uninstalling());
        assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);

        rig.oi
            .state
            .db
            .call(|db| db.conn.execute_batch("DROP TRIGGER refuse").unwrap());
        rig.uninstall_phase();
        assert!(!rig.is_installed_or_uninstalling());
        assert_eq!(rig.held().len(), 1);
    }

    // spec: PGCL#cluster-deletion
    // spec: PGDA#held-databases
    #[test]
    fn a_cluster_being_changed_is_left_to_whoever_changes_it() {
        let mut rig = rig!("main");
        rig.shop_on("main");
        rig.uninstall();
        // As a deletion does while it waits for the reconcile loop.
        let main = "main".parse().unwrap();
        let held = rig
            .oi
            .block_on(rig.oi.state.driver.postgres_databases.hold_cluster(&main));

        rig.uninstall_phase();
        assert!(rig.is_installed_or_uninstalling());
        assert!(rig.hold_faults().is_empty(), "waiting is not failing");

        // And what it does with the mapping.
        rig.oi.state.db.call(|db| {
            crate::runtime::postgres::mappings::remove(db, &"shop".parse().unwrap(), "orders")
                .unwrap()
        });
        drop(held);
        rig.uninstall_phase();
        assert!(!rig.is_installed_or_uninstalling());
        assert!(rig.held().is_empty(), "nothing needs holding any more");
    }

    // spec: PGCL#cluster-deletion
    // spec: PGDA#held-databases
    // spec: FLT#app-faults
    #[test]
    fn deleting_a_cluster_that_is_down_with_its_mappings_lets_a_waiting_uninstall_end() {
        let mut rig = rig!();
        rig.call(
            "/postgres/clusters/create",
            json!({
                "name": "down",
                "base_image": "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie",
            }),
        )
        .unwrap();
        rig.app("shop", SCRIPT);
        rig.map("shop", "down", json!({})).unwrap();
        rig.oi.state.db.call(|db| {
            crate::runtime::postgres::mappings::record_objects(
                db,
                &"shop".parse().unwrap(),
                "orders",
                &[None],
            )
            .unwrap();
        });
        rig.uninstall();
        rig.uninstall_phase();
        assert_eq!(rig.hold_faults().len(), 1);

        // Started first, so that the deletion always has a unit to see stopped.
        let cluster_units = |oi: &crate::oi::test_support::TestOi| {
            oi.block_on(
                oi.state
                    .driver
                    .process
                    .list_units("seedling-postgres.down-"),
            )
            .unwrap()
        };
        rig.oi.block_on(rig.reconciler.tick());
        assert_eq!(cluster_units(&rig.oi).len(), 1, "the cluster is started");

        // The reconcile loop is what stops the cluster the deletion waits on,
        // with the uninstall it is also busy with waiting on that cluster.
        let Rig { oi, reconciler, .. } = &mut rig;
        let started = std::time::Instant::now();
        let deleted = std::thread::scope(|scope| {
            let oi = &*oi;
            let deleting = scope.spawn(move || {
                oi.call(
                    "/postgres/clusters/delete",
                    json!({ "name": "down", "unmap": true }),
                )
            });
            while !deleting.is_finished() && started.elapsed() < Duration::from_secs(60) {
                oi.block_on(reconciler.tick());
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(deleting.is_finished(), "neither waits on the other");
            deleting.join().unwrap()
        });
        assert_eq!(deleted.unwrap()["unmapped"][0]["app"], "shop");
        assert!(cluster_units(&rig.oi).is_empty(), "the cluster is stopped");

        rig.uninstall_phase();
        assert!(!rig.is_installed_or_uninstalling());
        assert!(rig.hold_faults().is_empty());
        assert!(rig.held().is_empty());
    }
}

#[cfg(unix)]
mod stalled {
    use serde_json::json;

    use super::super::rig::Rig;
    use crate::runtime::postgres::held::{self, State};

    macro_rules! rig {
        () => {
            match Rig::start(&["main"]) {
                Some(rig) => rig,
                None => return,
            }
        };
    }

    /// A held database of `shop` on `main` whose drop has begun and cannot
    /// finish, because one of its roles owns a database of its own.
    fn dropping_and_stuck(rig: &Rig) -> held::HeldDatabase {
        rig.shop_on("main");
        rig.unmap().expect("unmaps");
        let held = rig.records().remove(0);
        let id = held.id;
        rig.oi
            .state
            .db
            .call(move |db| held::set_state(db, id, State::Held, State::Dropping).unwrap());
        rig.sql(
            "main",
            "postgres",
            "CREATE DATABASE elsewhere OWNER shop_orders_reporting_held_1",
        );
        held
    }

    // spec: PGDA#held-databases
    // spec: FLT#app-faults
    #[test]
    fn work_that_keeps_failing_faults_the_cluster_and_clears_once_it_finishes() {
        let mut rig = rig!();
        let held = dropping_and_stuck(&rig);

        for _ in 0..4 {
            rig.settle_now();
        }
        assert!(
            rig.stalled_faults().is_empty(),
            "four failures are not yet a stall"
        );

        rig.settle_now();

        let faults = rig.stalled_faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        let (app, subject, description) = &faults[0];
        // Against the cluster's key, so it outlives the app it was held from.
        assert_eq!(app, "_postgres/main");
        assert_eq!(*subject, held.id.to_string());
        for named in ["dropping", "shop_orders_held_1", "orders", "shop"] {
            assert!(description.contains(named), "{named}: {description}");
        }
        assert!(
            description.contains("shop_orders_reporting_held_1"),
            "it carries the latest failure: {description}"
        );

        // It goes on trying, and one fault stands however many fail.
        rig.settle_now();
        assert_eq!(rig.stalled_faults().len(), 1);

        rig.sql("main", "postgres", "DROP DATABASE elsewhere");
        rig.settle_now();

        assert!(rig.records().is_empty(), "the drop finishes");
        assert!(rig.stalled_faults().is_empty());
    }

    // spec: PGDA#held-databases
    #[test]
    fn a_held_database_whose_record_is_discarded_leaves_no_fault_behind() {
        let mut rig = rig!();
        dropping_and_stuck(&rig);
        for _ in 0..5 {
            rig.settle_now();
        }
        assert_eq!(rig.stalled_faults().len(), 1);

        // As a cluster's deletion discards the records of what it holds.
        rig.oi.state.db.call(|db| {
            held::discard_on_cluster(db, &"main".parse().unwrap()).unwrap();
        });
        rig.settle_now();

        assert!(rig.stalled_faults().is_empty());
    }

    // spec: PGDA#held-databases
    // spec: FLT#app-faults
    #[test]
    fn a_hold_an_uninstall_waits_on_is_left_to_its_own_fault() {
        let mut rig = rig!();
        rig.shop_on("main");
        // A hold recorded and not finished, as a lost connection leaves one.
        rig.oi.state.db.call(|db| {
            let owned = held::owned(db, &"shop".parse().unwrap(), "orders")
                .unwrap()
                .expect("recorded");
            let names = held::OnCluster {
                databases: [owned.dbname.clone()].into_iter().collect(),
                roles: owned
                    .roles
                    .iter()
                    .map(|(_, name)| (name.clone(), true))
                    .collect(),
            };
            held::record(db, &owned, &held::Cause::Uninstall, &names).unwrap();
        });
        rig.sql(
            "main",
            "shop_orders",
            "BEGIN; CREATE TABLE pending (id int); PREPARE TRANSACTION 'pending'",
        );
        rig.uninstall();

        for _ in 0..6 {
            rig.settle_now();
            rig.uninstall_phase_now();
        }

        assert!(rig.is_installed_or_uninstalling());
        assert!(
            rig.stalled_faults().is_empty(),
            "the uninstall's own fault covers it: {:?}",
            rig.stalled_faults()
        );
        assert_eq!(rig.hold_faults().len(), 1);
        assert_eq!(rig.records().len(), 1, "still unfinished");

        // Once the app is gone from the uninstall, it is this fault's again.
        rig.sql("main", "shop_orders", "ROLLBACK PREPARED 'pending'");
        rig.uninstall_phase_now();
        assert!(!rig.is_installed_or_uninstalling());
        assert!(rig.hold_faults().is_empty());
        assert!(rig.records().iter().all(|held| held.state == State::Held));
        assert_eq!(
            rig.call("/postgres/held/list", json!({})).unwrap()[0]["reason"],
            "App uninstalled"
        );
    }
}
