use std::collections::BTreeSet;

use super::*;
use crate::runtime::postgres::{admin::Session, clusters, testing::Server};

fn app() -> AppName {
    AppName::new("shop").expect("a valid app name")
}

fn cluster(major: u32) -> ClusterRecord {
    let mut record = ClusterRecord::for_tests("main");
    record.major = major;
    record
}

fn declared(extensions: &[&str], max: u32) -> Declared {
    Declared {
        declared: true,
        min_major: 18,
        port: 5432,
        connections: crate::defs::postgres::Connections { min: 1, max },
        extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
        roles: BTreeSet::from(["reporting".to_owned()]),
    }
}

fn live(extensions: &[&str]) -> Live {
    Live {
        app: app(),
        database: "orders".to_owned(),
        dbname: "app_orders".to_owned(),
        roles: vec![
            Role {
                declared: None,
                name: "app_orders".to_owned(),
                password: "owner-password".to_owned(),
                retired: false,
            },
            Role {
                declared: Some("reporting".to_owned()),
                name: "app_orders_reporting".to_owned(),
                password: "reporting-password".to_owned(),
                retired: false,
            },
        ],
        declared: declared(extensions, 20),
    }
}

/// A pass over databases mapped to `cluster`, with no one else holding any.
async fn pass(
    sockets: &Path,
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &[Live],
) -> Result<Standings, String> {
    for database in live {
        let (app, name, on) = (
            database.app.clone(),
            database.database.clone(),
            cluster.name.clone(),
        );
        db.call(move |db| {
            if clusters::get(db, &on).unwrap().is_none() {
                clusters::insert(db, &ClusterRecord::for_tests("main")).unwrap();
            }
            mappings::insert(db, &app, &name, &on, false).unwrap();
        });
    }
    super::pass(sockets, cluster, db, live, &Databases::default()).await
}

fn handle() -> (tempfile::TempDir, DbHandle) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let handle = DbHandle::open(&dir.path().join("seedling.db")).expect("the database opens");
    (dir, handle)
}

macro_rules! server {
    () => {
        match Server::start() {
            Some(server) => server,
            None => {
                eprintln!("no PostgreSQL server is installed; skipping");
                return;
            }
        }
    };
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_live_database_is_created_with_its_roles_and_made_ready() {
    let server = server!();
    let (_dir, handle) = handle();
    let live = live(&["plpgsql"]);

    let standings = pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .expect("the pass runs");

    assert_eq!(
        standings[&(app(), "orders".to_owned())],
        Standing::Ready,
        "{standings:?}"
    );
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    assert!(admin.database_exists("app_orders").await.unwrap());
    assert_eq!(
        admin.database_owner("app_orders").await,
        Ok(Some("app_orders".to_owned()))
    );
    assert_eq!(
        admin.role_attributes("app_orders_reporting").await,
        Ok(Some(RoleAttributes::APP))
    );
    assert_eq!(
        admin
            .password_is("app_orders_reporting", "reporting-password")
            .await,
        Ok(Some(true))
    );
    assert_eq!(admin.connection_limit("app_orders").await, Ok(Some(20)));
    assert!(!admin.public_may_connect("app_orders").await.unwrap());
    assert!(!admin.public_may_connect("postgres").await.unwrap());
    assert!(!admin.public_may_connect("template1").await.unwrap());
    assert!(
        admin
            .may_connect("app_orders_reporting", "app_orders")
            .await
            .unwrap()
    );
    // The objects are recorded as the database's.
    let recorded = handle
        .call(|db| mappings::objects(db, &app(), "orders"))
        .unwrap();
    assert_eq!(
        recorded,
        BTreeSet::from([None, Some("reporting".to_owned())])
    );
}

// spec: PGDB#builder-methods
#[tokio::test]
async fn a_connection_maximum_past_what_postgres_holds_is_set_as_the_most_it_holds() {
    let server = server!();
    let (_dir, handle) = handle();
    let mut live = live(&[]);
    live.declared = declared(&[], u32::MAX);

    let standings = pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .expect("the pass runs");

    assert_eq!(
        standings[&(app(), "orders".to_owned())],
        Standing::Ready,
        "{standings:?}"
    );
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    assert_eq!(
        admin.connection_limit("app_orders").await,
        Ok(Some(i32::MAX))
    );
}

/// A database placed by an operator, owned by a role of another host, with
/// the roles the adoption would take over.
async fn placed(server: &Server) -> Session {
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    admin
        .run_for_tests(
            "placed",
            "CREATE ROLE foreign_owner LOGIN SUPERUSER; \
             CREATE ROLE app_orders LOGIN SUPERUSER CREATEDB PASSWORD 'old'",
        )
        .await
        .unwrap();
    admin
        .create_database("app_orders", "foreign_owner")
        .await
        .unwrap();
    admin
}

// spec: PGDA#adoption-of-placed-databases
#[tokio::test]
async fn an_adoption_the_cluster_cannot_hold_leaves_the_placed_database_alone() {
    let server = server!();
    let (_dir, handle) = handle();
    let admin = placed(&server).await;
    let live = live(&[]);
    let all: Vec<_> = live.roles.iter().map(|r| r.declared.clone()).collect();
    handle
        .call(move |db| mappings::record_objects(db, &app(), "orders", &all))
        .unwrap();

    // The cluster runs an older major than the database needs, which is read
    // off the cluster and changes nothing.
    let refused = adopt(&server.sockets(), &cluster(17), &handle, &live)
        .await
        .expect_err("the cluster cannot hold it");

    assert!(
        matches!(refused, NotAdopted::Untouched(_)),
        "{refused:?}, so the caller cannot tell the database was left alone"
    );
    assert!(refused.reason().contains("major version 17"), "{refused:?}");
    // The operator's role is as they left it: its password is not reset, and
    // its attributes are not cut back.
    assert_eq!(admin.password_is("app_orders", "old").await, Ok(Some(true)));
    assert_eq!(
        admin
            .role_attributes("app_orders")
            .await
            .unwrap()
            .map(|a| a.superuser),
        Some(true)
    );
}

// spec: PGDA#adoption-of-placed-databases
#[tokio::test]
async fn an_adoption_that_has_begun_says_so_rather_than_reading_as_untouched() {
    let server = server!();
    let (_dir, handle) = handle();
    let admin = placed(&server).await;

    // Nothing records the objects as this database's, which the readiness
    // check at the end of the takeover refuses.
    let refused = adopt(&server.sockets(), &cluster(18), &handle, &live(&[]))
        .await
        .expect_err("the objects are not recorded as the database's");

    assert!(
        matches!(refused, NotAdopted::TakenOver(_)),
        "{refused:?}, so the caller would undo a mapping the database now needs"
    );
    // The takeover did happen: the role's password is the recorded one.
    assert_eq!(
        admin.password_is("app_orders", "owner-password").await,
        Ok(Some(true))
    );
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_database_no_longer_mapped_to_the_cluster_is_left_alone() {
    let server = server!();
    let (_dir, handle) = handle();
    let live = live(&[]);

    let standings = super::pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
        &Databases::default(),
    )
    .await
    .expect("the pass runs");

    assert!(standings.is_empty(), "{standings:?}");
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    assert!(!admin.database_exists("app_orders").await.unwrap());
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_database_that_is_ready_is_left_as_it_is() {
    let server = server!();
    let (_dir, handle) = handle();
    let live = live(&[]);
    pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .unwrap();
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    let verifier = |role: &'static str| {
        let admin = &admin;
        async move {
            admin
                .query_text("SELECT rolpassword FROM pg_authid WHERE rolname = $1", role)
                .await
                .unwrap()
        }
    };
    let before = verifier("app_orders").await;

    let standings = pass(&server.sockets(), &cluster(18), &handle, &[live])
        .await
        .unwrap();

    assert_eq!(standings[&(app(), "orders".to_owned())], Standing::Ready);
    assert_eq!(
        verifier("app_orders").await,
        before,
        "a password that is already right is not set again"
    );
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_drifted_password_limit_and_role_are_corrected() {
    let server = server!();
    let (_dir, handle) = handle();
    let live = live(&[]);
    pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .unwrap();
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    admin.set_password("app_orders", "tampered").await.unwrap();
    admin.set_connection_limit("app_orders", 3).await.unwrap();
    admin
        .set_role_attributes(
            "app_orders_reporting",
            RoleAttributes {
                create_db: true,
                ..RoleAttributes::APP
            },
        )
        .await
        .unwrap();

    let standings = pass(&server.sockets(), &cluster(18), &handle, &[live])
        .await
        .unwrap();

    assert_eq!(standings[&(app(), "orders".to_owned())], Standing::Ready);
    assert_eq!(
        admin.password_is("app_orders", "owner-password").await,
        Ok(Some(true))
    );
    assert_eq!(admin.connection_limit("app_orders").await, Ok(Some(20)));
    assert_eq!(
        admin.role_attributes("app_orders_reporting").await,
        Ok(Some(RoleAttributes::APP))
    );
}

// spec: PGDA#mappings
#[tokio::test]
async fn an_unrecorded_object_under_a_recorded_name_is_left_alone() {
    let server = server!();
    let (_dir, handle) = handle();
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    admin
        .create_role("app_orders", RoleAttributes::APP, "operators")
        .await
        .unwrap();

    let standings = pass(&server.sockets(), &cluster(18), &handle, &[live(&[])])
        .await
        .unwrap();

    let standing = &standings[&(app(), "orders".to_owned())];
    let reason = standing.reason().expect("not ready");
    assert!(
        reason.contains("app_orders") && reason.contains("adopt"),
        "{reason}"
    );
    assert!(!admin.database_exists("app_orders").await.unwrap());
    assert_eq!(
        admin.password_is("app_orders", "operators").await,
        Ok(Some(true)),
        "the operator's role is untouched"
    );
}

// spec: PGDA#readiness
#[tokio::test]
async fn an_older_cluster_leaves_the_database_not_ready_and_creates_nothing() {
    let server = server!();
    let (_dir, handle) = handle();
    let mut wants_newer = live(&[]);
    wants_newer.declared.min_major = 19;

    let standings = pass(&server.sockets(), &cluster(18), &handle, &[wants_newer])
        .await
        .unwrap();

    let reason = standings[&(app(), "orders".to_owned())]
        .reason()
        .unwrap()
        .to_owned();
    assert!(reason.contains("at least 19"), "{reason}");
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    assert!(!admin.database_exists("app_orders").await.unwrap());
}

// spec: PGDA#readiness
#[tokio::test]
async fn an_extension_the_cluster_does_not_run_leaves_the_database_not_ready() {
    let server = server!();
    let (_dir, handle) = handle();

    let standings = pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        &[live(&["no_such_extension"])],
    )
    .await
    .unwrap();

    let reason = standings[&(app(), "orders".to_owned())]
        .reason()
        .unwrap()
        .to_owned();
    assert!(reason.contains("no_such_extension"), "{reason}");
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_role_the_definition_stopped_declaring_cannot_log_in_but_is_kept() {
    let server = server!();
    let (_dir, handle) = handle();
    let mut live = live(&[]);
    pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .unwrap();
    live.roles[1].retired = true;

    pass(
        &server.sockets(),
        &cluster(18),
        &handle,
        std::slice::from_ref(&live),
    )
    .await
    .unwrap();

    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    assert_eq!(
        admin.role_attributes("app_orders_reporting").await,
        Ok(Some(RoleAttributes::RETIRED))
    );

    live.roles[1].retired = false;
    pass(&server.sockets(), &cluster(18), &handle, &[live])
        .await
        .unwrap();
    assert_eq!(
        admin.role_attributes("app_orders_reporting").await,
        Ok(Some(RoleAttributes::APP)),
        "it logs in again once the definition declares it again"
    );
}

// spec: PGDA#adoption-of-placed-databases
#[tokio::test]
async fn a_placed_database_is_taken_over_on_the_same_terms_as_one_the_runtime_made() {
    let server = server!();
    let (_dir, handle) = handle();
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    admin
        .run_for_tests(
            "placed",
            "CREATE ROLE foreign_owner LOGIN SUPERUSER; \
             CREATE ROLE app_orders LOGIN SUPERUSER CREATEDB PASSWORD 'old'; \
             GRANT foreign_owner TO app_orders",
        )
        .await
        .unwrap();
    admin
        .create_database("app_orders", "foreign_owner")
        .await
        .unwrap();
    Session::connect(&server.sockets(), "app_orders")
        .await
        .unwrap()
        .run_for_tests(
            "populate",
            "CREATE TABLE t (id int); ALTER TABLE t OWNER TO foreign_owner; \
             CREATE COLLATION c (locale = 'C'); ALTER COLLATION c OWNER TO foreign_owner",
        )
        .await
        .unwrap();
    let live = live(&["plpgsql"]);
    let all: Vec<_> = live.roles.iter().map(|r| r.declared.clone()).collect();
    handle
        .call(move |db| mappings::record_objects(db, &app(), "orders", &all))
        .unwrap();

    assert_eq!(
        placement(&server.sockets(), "app_orders").await,
        Ok(Placement::Placed)
    );
    adopt(&server.sockets(), &cluster(18), &handle, &live)
        .await
        .expect("adopts");

    assert_eq!(
        admin.role_attributes("app_orders").await,
        Ok(Some(RoleAttributes::APP))
    );
    assert!(admin.memberships("app_orders").await.unwrap().is_empty());
    assert_eq!(
        admin.database_owner("app_orders").await,
        Ok(Some("app_orders".to_owned()))
    );
    assert_eq!(
        admin.password_is("app_orders", "owner-password").await,
        Ok(Some(true))
    );
    let inside = Session::connect(&server.sockets(), "app_orders")
        .await
        .unwrap();
    let table_owner = inside
        .query_text("SELECT tableowner FROM pg_tables WHERE tablename = $1", "t")
        .await;
    assert_eq!(table_owner.as_deref(), Some("app_orders"));
    // A kind of object the ownership sweep does not name still follows the
    // database, through the reassignment of what its own owner held.
    let collation_owner = inside
        .query_text(
            "SELECT r.rolname FROM pg_collation c JOIN pg_roles r ON r.oid = c.collowner \
             WHERE c.collname = $1",
            "c",
        )
        .await;
    assert_eq!(collation_owner.as_deref(), Some("app_orders"));
    assert_eq!(
        placement(&server.sockets(), "missing").await,
        Ok(Placement::Absent)
    );
}
