#![cfg(unix)]

use serde_json::json;

use super::*;
use crate::system::reconcile::rig::Rig;

macro_rules! rig {
    ($($cluster:literal),*) => {
        match Rig::start(&[$($cluster),*]) {
            Some(rig) => rig,
            None => return,
        }
    };
}

/// Run `work` on the cluster `main` of `rig`, as a request does.
fn on_main<T>(rig: &Rig, work: impl AsyncFnOnce(Place<'_>) -> T) -> T {
    let name: PostgresClusterName = "main".parse().unwrap();
    let sockets = rig.oi.state.driver.volume_store.postgres_socket_dir(&name);
    let cluster = ClusterRecord::for_tests("main");
    rig.oi.block_on(work(Place {
        cluster: &cluster,
        sockets: &sockets,
        db: &rig.oi.state.db,
        cipher: &rig.oi.state.cipher,
    }))
}

/// Record a hold of `shop`'s database for `cause`, with `change` made to its
/// mapping, and stop there.
fn recorded(rig: &Rig, cause: Cause, change: held::MappingChange) -> Hold {
    on_main(rig, async |place| {
        let owned = place
            .db
            .call(|db| held::owned(db, &"shop".parse().unwrap(), "orders"))
            .unwrap()
            .expect("something is recorded");
        let names = on_cluster(&place).await.unwrap();
        let (of, on) = (owned.clone(), names.clone());
        let held = commit(place.db, move |db| {
            let held = held::record(db, &of, &cause, &on)?;
            held::change_mapping(db, &of.mapping, &change)?;
            Ok(held)
        })
        .unwrap();
        Hold::new(held, owned, &names)
    })
}

fn kinds(rig: &mut Rig) -> Vec<String> {
    rig.events()
        .iter()
        .map(|event| event["type"].as_str().unwrap().to_owned())
        .collect()
}

// spec: PGDA#held-databases
#[test]
fn a_hold_a_restart_interrupts_before_the_renaming_is_finished_by_the_reconciler() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    recorded(&rig, Cause::Unmapping, held::MappingChange::Remove);
    rig.events();
    rig.restart_runtime();

    // While the cluster is down nothing is done, and nothing given up on.
    rig.stop("main");
    rig.settle();
    assert_eq!(rig.records()[0].state, State::Holding);
    // A mapping made meanwhile has nothing made for it, as the name is still
    // the held database's.
    rig.map("shop", "main", json!({})).unwrap();
    rig.run("main");
    rig.make_ready();
    let listed = rig.listed();
    assert!(
        listed["not_ready"]
            .as_str()
            .unwrap()
            .contains("holding its previous database"),
        "{listed}"
    );
    assert_eq!(rig.note("main", "shop_orders").as_deref(), Some("here"));

    rig.settle();
    assert_eq!(rig.records()[0].state, State::Held);
    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
    assert!(rig.roles("main").iter().all(|(_, login)| !login));
    assert_eq!(
        kinds(&mut rig),
        [
            "PostgresDatabaseMapped",
            "PostgresDatabaseHeld",
            "PostgresDatabaseUnmapped"
        ]
    );
    rig.make_ready();
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
    assert_eq!(rig.note("main", "shop_orders"), None);
}

// spec: PGDA#held-databases
#[test]
fn a_hold_a_restart_interrupts_after_the_renaming_is_only_recorded_as_finished() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    let hold = recorded(&rig, Cause::Uninstall, held::MappingChange::Keep);
    on_main(&rig, async |place| carry_out(&place, &hold).await).unwrap();
    assert_eq!(rig.records()[0].state, State::Holding);
    // Were it renamed again, this would be in the way.
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");
    rig.restart_runtime();

    rig.settle();

    assert_eq!(rig.records()[0].state, State::Held);
    assert_eq!(rig.databases("main"), ["shop_orders", "shop_orders_held_1"]);
}

// spec: PGDA#held-databases
#[test]
fn a_hold_whose_database_is_gone_from_the_cluster_ends_with_nothing_held() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    recorded(&rig, Cause::Unmapping, held::MappingChange::Remove);
    rig.sql("main", "postgres", "DROP DATABASE shop_orders WITH (FORCE)");
    rig.events();

    rig.settle();

    assert!(rig.records().is_empty());
    assert!(rig.roles("main").is_empty(), "{:?}", rig.roles("main"));
    assert_eq!(kinds(&mut rig), ["PostgresDatabaseUnmapped"]);
}

// spec: PGDA#held-databases
#[test]
fn a_renaming_that_cannot_be_told_from_its_absence_is_left_unfinished() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    let hold = recorded(&rig, Cause::Unmapping, held::MappingChange::Remove);
    rig.stop("main");

    let left = on_main(&rig, async |place| carry_out(&place, &hold).await).unwrap_err();

    assert!(matches!(left, NotDone::Unfinished(_)), "{left:?}");
    assert_eq!(rig.records()[0].state, State::Holding);
    assert_eq!(rig.mapped_to(), None);
    // Asked for again, the unfinished hold comes first.
    rig.map("shop", "main", json!({})).unwrap();
    let refused = rig.unmap().unwrap_err();
    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("has not finished"), "{}", refused.1);

    rig.run("main");
    rig.settle();
    assert_eq!(rig.records()[0].state, State::Held);
    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
}

// spec: PGDA#held-databases
#[test]
fn a_database_being_held_is_not_adopted_from_under_the_hold() {
    let rig = rig!("main");
    rig.shop_on("main");
    recorded(&rig, Cause::Unmapping, held::MappingChange::Remove);

    let refused = rig
        .map("shop", "main", json!({ "adopt": true }))
        .unwrap_err();

    assert_eq!(refused.0, "requirements_invalid");
    assert!(refused.1.contains("nothing to adopt"), "{}", refused.1);
    assert_eq!(rig.records()[0].state, State::Held, "the hold is finished");
    assert_eq!(rig.mapped_to(), None);
}

// spec: PGDA#remapping
// spec: PGM#remapping-a-database
#[test]
fn undoing_a_remapping_puts_the_previous_database_back_with_its_logins() {
    let rig = rig!("main", "other");
    rig.shop_on("main");
    // A role the definition no longer declares could not log in before it.
    rig.sql(
        "main",
        "postgres",
        "ALTER ROLE shop_orders_reporting NOLOGIN",
    );
    let before = rig.oi.state.db.call(|db| {
        mappings::get(db, &"shop".parse().unwrap(), "orders")
            .unwrap()
            .unwrap()
    });
    let other: PostgresClusterName = "other".parse().unwrap();
    let hold = recorded(
        &rig,
        Cause::Remapping(other.clone()),
        held::MappingChange::MoveTo {
            cluster: other,
            roles: vec![None],
        },
    );
    assert_eq!(rig.mapped_to().as_deref(), Some("other"));
    on_main(&rig, async |place| {
        carry_out(&place, &hold).await.unwrap();
        undo(&place, &hold).await.unwrap();
    });

    assert!(rig.records().is_empty());
    assert_eq!(rig.databases("main"), ["shop_orders"]);
    assert_eq!(
        rig.roles("main"),
        [
            ("shop_orders".to_owned(), true),
            ("shop_orders_reporting".to_owned(), false)
        ]
    );
    let after = rig.oi.state.db.call(|db| {
        let app = "shop".parse().unwrap();
        assert_eq!(mappings::objects(db, &app, "orders").unwrap().len(), 2);
        mappings::get(db, &app, "orders").unwrap().unwrap()
    });
    assert_eq!(after, before);
}

/// Record a restore of the held database, and stop there.
fn restoring(rig: &Rig) -> Restore {
    on_main(rig, async |place| {
        let held = place.db.call(|db| held::list(db).unwrap().remove(0));
        let names = on_cluster(&place).await.unwrap();
        let cipher = Arc::clone(place.cipher);
        let restoring = place
            .db
            .call(move |db| held::begin_restore(db, &cipher, &held, &names))
            .unwrap();
        match restoring {
            held::Restoring::Recorded(restore) => *restore,
            other => panic!("{other:?}"),
        }
    })
}

// spec: PGDA#held-databases
#[test]
fn a_restore_a_restart_interrupts_ends_mapped_wherever_it_stopped() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    for renamed in [false, true] {
        rig.unmap().expect("unmaps");
        let restore = restoring(&rig);
        assert!(rig.held().is_empty(), "it is mapped, so it is not listed");
        assert_eq!(rig.mapped_to().as_deref(), Some("main"));
        if renamed {
            let done = on_main(&rig, async |place| {
                rename(&place, &restore.held, Naming::Recorded).await
            });
            assert_eq!(done, Renamed::Yes);
        }
        rig.make_ready();
        let listed = rig.listed();
        assert!(
            listed["not_ready"]
                .as_str()
                .unwrap()
                .contains("restoring it"),
            "{listed}"
        );
        rig.events();
        rig.restart_runtime();

        rig.settle();

        assert!(rig.records().is_empty());
        assert_eq!(rig.databases("main"), ["shop_orders"]);
        assert_eq!(rig.note("main", "shop_orders").as_deref(), Some("here"));
        assert!(rig.roles("main").iter().all(|(_, login)| *login));
        let events = rig.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["restored"], restore.held.id.to_string());
        rig.make_ready();
        assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
    }
}

// spec: PGDA#held-databases
// spec: PGM#mapping-a-database
#[test]
fn a_restore_the_cluster_refuses_leaves_the_database_held() {
    let rig = rig!("main");
    rig.shop_on("main");
    rig.unmap().expect("unmaps");
    let names = |rig: &Rig| {
        rig.oi
            .state
            .db
            .call(|db| super::super::databases::taken_roles(db).unwrap())
    };
    // A role that has no recorded name until the restore gives it one.
    rig.oi.state.db.call(|db| {
        db.conn
            .execute(
                "DELETE FROM postgres_database_names WHERE role = 'reporting'",
                [],
            )
            .unwrap()
    });
    let before = names(&rig);
    let recorded = restoring(&rig);
    assert_ne!(names(&rig), before);
    // Placed since the names were looked at.
    rig.sql("main", "postgres", "CREATE DATABASE shop_orders");

    let refused = on_main(&rig, async |place| restore(&place, &recorded).await).unwrap_err();

    assert!(matches!(refused, NotDone::Unchanged(_)), "{refused:?}");
    assert_eq!(rig.records()[0].state, State::Held);
    assert_eq!(rig.mapped_to(), None);
    assert_eq!(names(&rig), before, "the name it allocated is free again");
    assert_eq!(rig.databases("main"), ["shop_orders", "shop_orders_held_1"]);
    assert!(rig.roles("main").iter().all(|(_, login)| !login));
}

// spec: PGDA#held-databases
#[test]
fn a_drop_interrupted_between_the_database_and_its_roles_is_finished() {
    let mut rig = rig!("main");
    rig.shop_on("main");
    rig.unmap().expect("unmaps");
    let id = rig.records()[0].id;
    rig.oi
        .state
        .db
        .call(move |db| held::set_state(db, id, State::Held, State::Dropping).unwrap());
    rig.sql("main", "postgres", "DROP DATABASE shop_orders_held_1");
    rig.events();
    rig.restart_runtime();

    rig.settle();

    assert!(rig.roles("main").is_empty(), "{:?}", rig.roles("main"));
    assert!(rig.records().is_empty());
    assert_eq!(kinds(&mut rig), ["PostgresHeldDatabaseDropped"]);
}

// spec: PGDA#adoption-of-placed-databases
// spec: PGDA#held-databases
#[test]
fn a_remapping_interrupted_before_its_adoption_is_adopted_by_the_readiness_pass() {
    let mut rig = rig!("main", "other");
    rig.shop_on("main");
    rig.sql("other", "postgres", "CREATE ROLE placer");
    rig.sql(
        "other",
        "postgres",
        "CREATE DATABASE shop_orders OWNER placer",
    );
    rig.sql(
        "other",
        "shop_orders",
        "CREATE TABLE placed (id int); CREATE ROLE stray; ALTER TABLE placed OWNER TO stray",
    );
    let other: PostgresClusterName = "other".parse().unwrap();
    recorded(
        &rig,
        Cause::Remapping(other.clone()),
        held::MappingChange::MoveTo {
            cluster: other,
            roles: vec![None, Some("reporting".to_owned())],
        },
    );
    rig.events();
    rig.restart_runtime();

    rig.settle();
    rig.make_ready();

    assert_eq!(
        kinds(&mut rig),
        ["PostgresDatabaseHeld", "PostgresDatabaseRemapped"]
    );
    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
    assert_eq!(rig.listed()["ready"], true, "{}", rig.listed());
    let inside = rig.session("other", "shop_orders");
    let owner = rig.oi.block_on(inside.query_text(
        "SELECT tableowner FROM pg_tables WHERE tablename = $1",
        "placed",
    ));
    assert_eq!(owner.as_deref(), Some("shop_orders"));
}

/// Unmap `shop`'s database, ending the runtime's session while the server
/// waits to commit the renaming, with the cluster out of reach from then on
/// where `then_down` says so.
fn unmap_losing_the_connection(rig: &Rig, then_down: bool) -> (String, String) {
    // Conflicts with the renaming's own lock, and with nothing before it.
    let blocker = rig.session("main", "postgres");
    rig.oi
        .block_on(blocker.run_for_tests(
            "block the renaming",
            "BEGIN; COMMENT ON DATABASE shop_orders IS 'busy'",
        ))
        .unwrap();
    let watcher = rig.session("main", "postgres");
    let waiting = "SELECT pid::text FROM pg_stat_activity \
                   WHERE query LIKE $1 AND wait_event_type = 'Lock'";
    std::thread::scope(|scope| {
        let unmapping = scope.spawn(|| {
            rig.oi.call(
                "/postgres/databases/unmap",
                json!({ "app": "shop", "database": "orders" }),
            )
        });
        let pid = loop {
            assert!(!unmapping.is_finished(), "the renaming waits for the lock");
            if let Some(pid) = rig
                .oi
                .block_on(watcher.query_text(waiting, "ALTER DATABASE%"))
            {
                break pid;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if then_down {
            rig.stop("main");
        }
        rig.oi
            .block_on(watcher.run_for_tests(
                "end the session",
                &format!("SELECT pg_terminate_backend({pid})"),
            ))
            .unwrap();
        unmapping.join().unwrap().unwrap_err()
    })
}

// spec: PGDA#held-databases
// spec: PGM#unmapping-a-database
#[test]
fn a_connection_lost_during_the_renaming_is_looked_into_before_it_is_answered_for() {
    let mut rig = rig!("main");
    rig.shop_on("main");

    // The cluster can still be asked, and says that nothing was renamed.
    let refused = unmap_losing_the_connection(&rig, false);
    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("nothing has changed"), "{}", refused.1);
    assert!(rig.records().is_empty());
    assert_eq!(rig.mapped_to().as_deref(), Some("main"));
    assert!(rig.roles("main").iter().all(|(_, login)| *login));

    // It cannot, so neither answer is given, and the hold is finished later.
    let refused = unmap_losing_the_connection(&rig, true);
    assert_eq!(refused.0, "internal");
    assert!(refused.1.contains("will finish it"), "{}", refused.1);
    assert_eq!(rig.records()[0].state, State::Holding);
    rig.run("main");
    rig.settle();
    assert_eq!(rig.records()[0].state, State::Held);
    assert_eq!(rig.databases("main"), ["shop_orders_held_1"]);
}
