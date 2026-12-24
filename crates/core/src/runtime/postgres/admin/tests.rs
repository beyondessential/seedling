use super::*;
use crate::runtime::postgres::testing::Server;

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

#[test]
fn identifiers_and_literals_are_quoted() {
    assert_eq!(ident("app_orders"), "\"app_orders\"");
    assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    assert_eq!(literal("it's"), "'it''s'");
    assert_eq!(literal("back\\slash"), "'back\\slash'");
}

#[test]
fn a_role_is_created_with_exactly_the_attributes_the_runtime_sets() {
    assert_eq!(
        create_role_sql("app_orders", RoleAttributes::APP, "pw"),
        "CREATE ROLE \"app_orders\" LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION \
         NOBYPASSRLS PASSWORD 'pw'"
    );
    assert_eq!(
        alter_role_sql("app_orders", RoleAttributes::RETIRED),
        "ALTER ROLE \"app_orders\" NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION \
         NOBYPASSRLS"
    );
}

#[test]
fn a_malformed_verifier_matches_nothing() {
    assert!(!scram_matches("", "pw"));
    assert!(!scram_matches("md5abcdef", "pw"));
    assert!(!scram_matches("SCRAM-SHA-256$4096:salt", "pw"));
    assert!(!scram_matches("SCRAM-SHA-256$0:c2FsdA==$AAAA:BBBB", "pw"));
}

#[test]
fn a_verifier_past_the_iteration_cap_is_not_recomputed() {
    assert!(!scram_matches(
        "SCRAM-SHA-256$4294967295:c2FsdA==$AAAA:BBBB",
        "pw"
    ));
}

// spec: PGDA#readiness
#[tokio::test]
async fn a_password_is_compared_with_the_servers_own_verifier() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .expect("connects");
    admin
        .create_role("app_orders", RoleAttributes::APP, "correct horse")
        .await
        .expect("creates");

    assert_eq!(
        admin.password_is("app_orders", "correct horse").await,
        Ok(Some(true))
    );
    assert_eq!(
        admin.password_is("app_orders", "wrong horse").await,
        Ok(Some(false))
    );
    assert_eq!(admin.password_is("missing", "pw").await, Ok(None));
}

// spec: PGDA#roles
#[tokio::test]
async fn a_role_can_connect_only_to_its_own_database() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .expect("connects");
    for role in ["app_orders", "app_audit"] {
        admin
            .create_role(role, RoleAttributes::APP, "pw")
            .await
            .expect("creates");
    }
    for (db, owner) in [("app_orders", "app_orders"), ("app_audit", "app_audit")] {
        admin.create_database(db, owner).await.expect("creates");
    }

    // A new database is open to every role until it is restricted.
    assert!(admin.public_may_connect("app_orders").await.unwrap());
    for db in ["app_orders", "app_audit", "postgres", "template1"] {
        admin.revoke_public_connect(db).await.expect("revokes");
        assert!(!admin.public_may_connect(db).await.unwrap());
    }
    admin
        .grant_connect("app_orders", "app_orders")
        .await
        .expect("grants");

    assert!(admin.may_connect("app_orders", "app_orders").await.unwrap());
    assert!(!admin.may_connect("app_orders", "app_audit").await.unwrap());
    assert!(!admin.may_connect("app_orders", "postgres").await.unwrap());
    assert!(!admin.may_connect("app_orders", "template1").await.unwrap());
}

// spec: PGDB#builder-methods
#[tokio::test]
async fn a_databases_connection_limit_is_read_and_set() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .expect("connects");
    admin
        .create_role("app_orders", RoleAttributes::APP, "pw")
        .await
        .unwrap();
    admin
        .create_database("app_orders", "app_orders")
        .await
        .unwrap();

    assert_eq!(admin.connection_limit("app_orders").await, Ok(Some(-1)));
    admin.set_connection_limit("app_orders", 20).await.unwrap();
    assert_eq!(admin.connection_limit("app_orders").await, Ok(Some(20)));
    assert_eq!(admin.connection_limit("missing").await, Ok(None));
}

// spec: PGDA#adoption-of-placed-databases
#[tokio::test]
async fn a_placed_roles_attributes_and_memberships_are_read() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .expect("connects");
    admin
        .run("setup", "CREATE ROLE placed LOGIN SUPERUSER CREATEDB; CREATE ROLE group_a; GRANT group_a TO placed")
        .await
        .unwrap();

    let attributes = admin.role_attributes("placed").await.unwrap().unwrap();
    assert!(attributes.superuser && attributes.create_db);
    assert_eq!(
        admin.memberships("placed").await,
        Ok(vec!["group_a".to_owned()])
    );

    admin
        .set_role_attributes("placed", RoleAttributes::APP)
        .await
        .unwrap();
    admin.revoke_membership("group_a", "placed").await.unwrap();
    assert_eq!(
        admin.role_attributes("placed").await,
        Ok(Some(RoleAttributes::APP))
    );
    assert!(admin.memberships("placed").await.unwrap().is_empty());
    assert_eq!(admin.role_attributes("nobody").await, Ok(None));
}

// spec: PGDA#adoption-of-placed-databases
#[tokio::test]
async fn every_object_in_a_placed_database_is_taken_over_by_the_owner() {
    let server = server!();
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap();
    admin
        .run(
            "setup",
            "CREATE ROLE old_owner LOGIN; CREATE ROLE new_owner LOGIN",
        )
        .await
        .unwrap();
    admin.create_database("placed", "old_owner").await.unwrap();
    let inside = Session::connect(&server.sockets(), "placed").await.unwrap();
    inside
        .run(
            "populate",
            "CREATE SCHEMA app AUTHORIZATION old_owner; \
             CREATE TABLE app.orders (id serial primary key, note text); \
             ALTER TABLE app.orders OWNER TO old_owner; \
             ALTER SEQUENCE app.orders_id_seq OWNER TO old_owner; \
             CREATE VIEW app.recent AS SELECT * FROM app.orders; \
             ALTER VIEW app.recent OWNER TO old_owner; \
             CREATE FUNCTION app.total() RETURNS int LANGUAGE sql AS 'SELECT 1'; \
             ALTER FUNCTION app.total() OWNER TO old_owner; \
             CREATE TYPE app.mood AS ENUM ('ok'); \
             ALTER TYPE app.mood OWNER TO old_owner",
        )
        .await
        .unwrap();

    admin
        .set_database_owner("placed", "new_owner")
        .await
        .unwrap();
    inside.take_ownership("new_owner").await.unwrap();

    let foreign = inside
        .query_text(
            "SELECT string_agg(what, ',') FROM ( \
               SELECT 'schema ' || nspname AS what FROM pg_namespace \
                 WHERE nspname = 'app' AND pg_get_userbyid(nspowner) <> 'new_owner' \
               UNION ALL SELECT 'relation ' || relname FROM pg_class c \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'app' AND pg_get_userbyid(relowner) <> 'new_owner' \
               UNION ALL SELECT 'function ' || proname FROM pg_proc p \
                 JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = 'app' AND pg_get_userbyid(proowner) <> 'new_owner' \
               UNION ALL SELECT 'type ' || typname FROM pg_type t \
                 JOIN pg_namespace n ON n.oid = t.typnamespace \
                 WHERE n.nspname = 'app' AND typtype = 'e' \
                   AND pg_get_userbyid(typowner) <> 'new_owner' \
             ) x WHERE $1::text = $1::text",
            "",
        )
        .await;
    assert_eq!(
        foreign, None,
        "nothing is left to the old owner: {foreign:?}"
    );
}

/// A server with the database `one`, its owner role `one` and a second role
/// `two`, and a session to work on them.
async fn with_roles(server: &Server) -> Session {
    let admin = Session::connect(&server.sockets(), "postgres")
        .await
        .expect("connects");
    for role in ["one", "two"] {
        admin
            .create_role(role, RoleAttributes::APP, "pw")
            .await
            .expect("creates");
    }
    admin.create_database("one", "one").await.expect("creates");
    admin
}

fn pair(from: &str, to: &str) -> (String, String) {
    (from.to_owned(), to.to_owned())
}

// spec: PGDA#held-databases
#[tokio::test]
async fn a_renaming_that_fails_part_way_changes_no_name() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = with_roles(&server).await;
    admin
        .create_role("taken", RoleAttributes::APP, "pw")
        .await
        .unwrap();

    let refused = admin
        .rename(&Rename {
            database: pair("one", "one_held"),
            roles: vec![pair("one", "one_held"), pair("two", "taken")],
        })
        .await;
    assert!(matches!(refused, Err(Failure::Refused(_))), "{refused:?}");
    assert!(admin.database_exists("one").await.unwrap());
    assert!(admin.role_exists("one").await.unwrap());

    // The session is of use after the failure.
    admin
        .rename(&Rename {
            database: pair("one", "one_held"),
            roles: vec![pair("one", "one_held"), pair("two", "two_held")],
        })
        .await
        .expect("renames");
    assert!(admin.database_exists("one_held").await.unwrap());
    assert!(admin.role_exists("two_held").await.unwrap());
    assert!(!admin.role_exists("two").await.unwrap());
    assert_eq!(
        admin.password_is("two_held", "pw").await,
        Ok(Some(true)),
        "a password outlasts a renaming"
    );
}

// spec: PGDA#held-databases
#[tokio::test]
async fn a_session_that_is_ended_is_told_from_one_that_answered() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = with_roles(&server).await;
    let other = Session::connect(&server.sockets(), "one").await.unwrap();
    let pid = other.backend_pid().await.unwrap();
    assert!(admin.has_sessions("one").await.unwrap());

    assert!(admin.end_session(pid).await.unwrap());
    assert!(!admin.has_sessions("one").await.unwrap());
    let lost = other
        .rename(&Rename {
            database: pair("postgres", "x"),
            roles: Vec::new(),
        })
        .await;
    assert!(matches!(lost, Err(Failure::Lost(_))), "{lost:?}");
    assert!(
        admin.end_session(pid).await.unwrap(),
        "a session that is gone stays gone"
    );
}

// spec: PGDA#held-databases
#[tokio::test]
async fn what_keeps_a_role_from_being_dropped_with_its_database_is_named() {
    let Some(server) = Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let admin = with_roles(&server).await;
    admin.grant_connect("one", "two").await.unwrap();
    Session::connect(&server.sockets(), "one")
        .await
        .unwrap()
        .run_for_tests("own", "CREATE TABLE t (id int); ALTER TABLE t OWNER TO two")
        .await
        .unwrap();
    assert_eq!(
        admin.dependents_outside("two", "one").await,
        Ok(Vec::new()),
        "what goes with the database is in nobody's way"
    );

    admin.create_database("two_own", "two").await.unwrap();
    admin.grant_connect("postgres", "two").await.unwrap();
    Session::connect(&server.sockets(), "postgres")
        .await
        .unwrap()
        .run_for_tests("own", "CREATE TABLE t (id int); ALTER TABLE t OWNER TO two")
        .await
        .unwrap();
    assert_eq!(
        admin.dependents_outside("two", "one").await.unwrap(),
        [
            "database postgres",
            "database two_own",
            "objects in database postgres"
        ]
    );
}
