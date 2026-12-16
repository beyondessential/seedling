use super::*;
use crate::runtime::postgres::testing::Server;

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
