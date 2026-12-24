use super::*;
use crate::runtime::postgres::{
    clusters::{self, ClusterRecord},
    databases::RecordError,
};

fn db() -> Db {
    let db = Db::open_in_memory().expect("the database opens");
    clusters::insert(&db, &ClusterRecord::for_tests("main")).expect("inserts");
    db
}

fn app(name: &str) -> AppName {
    AppName::new(name).expect("a valid app name")
}

fn cluster() -> PostgresClusterName {
    PostgresClusterName::new("main").expect("a valid cluster name")
}

/// Allocate and record names for `of`'s database `orders` with the role
/// `reporting`, map it to `main`, and record it as on the cluster.
fn owned_by(db: &Db, of: &AppName) -> Owned {
    let cipher = Cipher::for_tests();
    let names = databases::names(db, &cipher, of).unwrap();
    names.get(&Key::role("orders", "reporting")).unwrap();
    databases::record(db, &cipher, of, &names.proposals()).unwrap();
    mappings::insert(db, of, "orders", &cluster(), false).unwrap();
    assert_eq!(
        owned(db, of, "orders").unwrap(),
        None,
        "nothing is made yet"
    );
    mappings::record_objects(db, of, "orders", &[None, Some("reporting".to_owned())]).unwrap();
    owned(db, of, "orders").unwrap().expect("recorded")
}

/// A cluster that has every name of `owned`.
fn having(owned: &Owned) -> OnCluster {
    OnCluster {
        databases: BTreeSet::from([owned.dbname.clone()]),
        roles: owned
            .roles
            .iter()
            .map(|(_, name)| (name.clone(), true))
            .collect(),
    }
}

// spec: PGDA#held-databases
#[test]
fn exactly_one_record_owns_a_database_through_a_hold_and_its_undoing() {
    let db = db();
    let shop = app("shop");
    let before = owned_by(&db, &shop);

    let held = record(&db, &before, &Cause::Unmapping, &having(&before)).unwrap();
    change_mapping(&db, &before.mapping, &MappingChange::Remove).unwrap();

    assert_eq!(owned(&db, &shop, "orders").unwrap(), None);
    assert_eq!(get(&db, held.id).unwrap(), Some(held.clone()));
    assert_eq!(held.state, State::Holding);
    assert_eq!(held.recorded_dbname, "shop_orders");
    assert_eq!(
        unfinished_of(&db, &shop, "orders", &cluster()).unwrap(),
        Some(held.clone())
    );

    undo_hold(&db, &held, &before).unwrap();
    assert_eq!(owned(&db, &shop, "orders").unwrap(), Some(before));
    assert!(list(&db).unwrap().is_empty());
}

// spec: PGDA#held-databases
#[test]
fn a_role_that_was_never_made_is_not_held() {
    let db = db();
    let before = owned_by(&db, &app("shop"));
    let mut names = having(&before);
    names.roles.remove("shop_orders_reporting");
    let held = record(&db, &before, &Cause::Uninstall, &names).unwrap();
    assert_eq!(held.roles.len(), 1);
    assert_eq!(held.roles[0].declared, None);
}

// spec: PGDA#allocation
// spec: PGDA#held-databases
#[test]
fn a_held_name_is_taken_from_every_app() {
    let db = db();
    let cipher = Cipher::for_tests();
    let before = owned_by(&db, &app("shop"));
    let held = record(&db, &before, &Cause::Unmapping, &having(&before)).unwrap();
    assert_eq!(held.dbname, "shop_orders_held_1");

    // An app and a database whose names build the held one.
    let other = app("shop-orders");
    let names = databases::names(&db, &cipher, &other).unwrap();
    let key = Key::database("held-1");
    let proposed = names.get(&key).unwrap();
    assert_eq!(proposed.dbname, "shop_orders_held_1_2");
    assert_eq!(proposed.role_name, "shop_orders_held_1_2");

    // Proposed before the hold took the name, and recorded after it.
    for (dbname, role_name) in [
        ("shop_orders_held_1", "free"),
        ("free", "shop_orders_reporting_held_1"),
    ] {
        let late = BTreeMap::from([(
            key.clone(),
            Allocation {
                dbname: dbname.to_owned(),
                role_name: role_name.to_owned(),
                password: "x".to_owned(),
            },
        )]);
        let refused = databases::record(&db, &cipher, &other, &late).unwrap_err();
        assert!(
            matches!(&refused, RecordError::NameTaken { name } if name.contains("held")),
            "{refused:?}"
        );
    }
}

// spec: PGDA#held-databases
#[test]
fn a_name_at_the_identifier_limit_is_held_under_one_that_fits_and_is_free() {
    let db = db();
    let long = app(&format!("a{}", "b".repeat(62)));
    let before = owned_by(&db, &long);
    assert_eq!(before.dbname.len(), 63);
    let first = record(&db, &before, &Cause::Unmapping, &having(&before)).unwrap();
    set_state(&db, first.id, State::Holding, State::Held).unwrap();
    let second = record(&db, &before, &Cause::Unmapping, &having(&before)).unwrap();

    let names: BTreeSet<&String> = [&first, &second]
        .into_iter()
        .flat_map(|held| held.roles.iter().map(|role| &role.name))
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(names.iter().all(|name| name.len() <= 63));
    assert_ne!(first.dbname, second.dbname);
}

// spec: PGM#held-databases
#[test]
fn held_databases_are_listed_by_cluster_app_database_and_id() {
    let db = db();
    clusters::insert(&db, &ClusterRecord::for_tests("early")).unwrap();
    let rows = [
        ("3", "main", "shop", "orders"),
        ("2", "main", "shop", "orders"),
        ("1", "main", "shop", "audit"),
        ("4", "main", "clinic", "orders"),
        ("5", "early", "shop", "orders"),
    ];
    for (id, cluster, app, database) in rows {
        db.conn
            .execute(
                "INSERT INTO postgres_held_databases VALUES \
                 (?1, ?2, ?3, ?4, ?1, 'x', 'uninstall', NULL, 'held', 'now')",
                [
                    &format!("00000000-0000-4000-8000-00000000000{id}"),
                    app,
                    database,
                    cluster,
                ],
            )
            .unwrap();
    }
    let ids: String = list(&db)
        .unwrap()
        .iter()
        .map(|held| held.id.to_string().pop().unwrap())
        .collect();
    assert_eq!(ids, "54123");
}

// spec: PGDA#held-databases
#[test]
fn a_state_moves_only_from_the_one_it_was_read_in() {
    let db = db();
    let before = owned_by(&db, &app("shop"));
    let held = record(&db, &before, &Cause::Unmapping, &having(&before)).unwrap();
    assert!(set_state(&db, held.id, State::Held, State::Dropping).is_err());
    set_state(&db, held.id, State::Holding, State::Held).unwrap();
    assert_eq!(get(&db, held.id).unwrap().unwrap().state, State::Held);
}
