//! Which cluster each app's Postgres database is mapped to, and which
//! database and roles on it the runtime has recorded as the database's.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::names::{AppName, PostgresClusterName};

use crate::runtime::db::Db;

/// The `role` column of the owner role's recorded object, which no
/// declaration names.
const OWNER: &str = "";

/// The mapping of one app's Postgres database.
// spec: PGDA#mappings
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub app: AppName,
    pub database: String,
    pub cluster: PostgresClusterName,
    /// Whether the mapping took over a database the cluster already held.
    pub adopted: bool,
    pub created_at: String,
    /// Whether that takeover has yet to finish.
    pub adopting: bool,
}

const COLUMNS: &str = "app, database, cluster, adopted, created_at, adopting";

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Mapping> {
    Ok(Mapping {
        app: row.get(0)?,
        database: row.get(1)?,
        cluster: row.get(2)?,
        adopted: row.get::<_, i64>(3)? != 0,
        created_at: row.get(4)?,
        adopting: row.get(5)?,
    })
}

/// `app`'s Postgres database `database`'s mapping, if it has one.
// spec: PGDA#mappings
pub fn get(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<Option<Mapping>> {
    db.conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM postgres_database_mappings WHERE app = ?1 AND database = ?2"
            ),
            params![app, database],
            from_row,
        )
        .optional()
}

/// Every mapping, ordered by app and then database.
// spec: PGDA#mappings
pub fn list(db: &Db) -> rusqlite::Result<Vec<Mapping>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_database_mappings ORDER BY app, database"
    ))?;
    stmt.query_map([], from_row)?.collect()
}

/// Every mapping of `app`'s databases.
// spec: PGDA#mappings
pub fn of_app(db: &Db, app: &AppName) -> rusqlite::Result<Vec<Mapping>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_database_mappings WHERE app = ?1 ORDER BY database"
    ))?;
    stmt.query_map([app], from_row)?.collect()
}

/// Every mapping to `cluster`.
// spec: PGDA#mappings
pub fn to_cluster(db: &Db, cluster: &PostgresClusterName) -> rusqlite::Result<Vec<Mapping>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_database_mappings WHERE cluster = ?1 \
         ORDER BY app, database"
    ))?;
    stmt.query_map([cluster], from_row)?.collect()
}

/// Record a mapping, in the caller's transaction. `false` where the Postgres
/// database already has one, in which case nothing is written.
// spec: PGDA#mappings
pub fn insert(
    db: &Db,
    app: &AppName,
    database: &str,
    cluster: &PostgresClusterName,
    adopted: bool,
) -> rusqlite::Result<bool> {
    let written = db.conn.execute(
        "INSERT INTO postgres_database_mappings \
             (app, database, cluster, adopted, created_at, adopting) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?4) ON CONFLICT (app, database) DO NOTHING",
        params![
            app,
            database,
            cluster,
            adopted,
            jiff::Timestamp::now().to_string()
        ],
    )?;
    Ok(written == 1)
}

/// Move a mapping to `cluster` by adopting the database it holds, in the
/// caller's transaction. `false` where the Postgres database has none.
// spec: PGDA#remapping
pub fn move_to(
    db: &Db,
    app: &AppName,
    database: &str,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<bool> {
    let changed = db.conn.execute(
        "UPDATE postgres_database_mappings SET cluster = ?3, adopted = 1, adopting = 1 \
         WHERE app = ?1 AND database = ?2",
        params![app, database, cluster],
    )?;
    Ok(changed == 1)
}

/// Record that the database a mapping adopted has been taken over.
// spec: PGDA#adoption-of-placed-databases
pub fn end_adoption(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE postgres_database_mappings SET adopting = 0 WHERE app = ?1 AND database = ?2",
        params![app, database],
    )?;
    Ok(())
}

/// Remove a mapping, in the caller's transaction, with the objects recorded
/// under it. `false` where the Postgres database had none.
// spec: PGDA#removing-a-mapping
pub fn remove(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<bool> {
    forget_objects(db, app, database)?;
    let removed = db.conn.execute(
        "DELETE FROM postgres_database_mappings WHERE app = ?1 AND database = ?2",
        params![app, database],
    )?;
    Ok(removed == 1)
}

/// The Postgres databases mapped to `cluster`, as `app/database`, for a
/// message naming them.
pub fn describe(mappings: &[Mapping]) -> String {
    mappings
        .iter()
        .map(|m| format!("{}/{}", m.app, m.database))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Put `mapping` back as it was, in the caller's transaction, whatever the
/// Postgres database's mapping is now.
// spec: PGDA#held-databases
pub fn put_back(db: &Db, mapping: &Mapping) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO postgres_database_mappings \
             (app, database, cluster, adopted, created_at, adopting) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (app, database) DO UPDATE SET \
             cluster = excluded.cluster, adopted = excluded.adopted, \
             created_at = excluded.created_at, adopting = excluded.adopting",
        params![
            mapping.app,
            mapping.database,
            mapping.cluster,
            mapping.adopted,
            mapping.created_at,
            mapping.adopting,
        ],
    )?;
    Ok(())
}

/// Remove every mapping of `app`'s databases and every object recorded for
/// them, in the caller's transaction.
// spec: TRD#deregistration
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM postgres_database_objects WHERE app = ?1",
        [app],
    )?;
    db.conn.execute(
        "DELETE FROM postgres_database_mappings WHERE app = ?1",
        [app],
    )?;
    Ok(())
}

/// The roles of `app`'s Postgres database `database` the runtime has recorded
/// as objects on its cluster, `None` standing for the owner role.
// spec: PGDA#readiness
pub fn objects(
    db: &Db,
    app: &AppName,
    database: &str,
) -> rusqlite::Result<BTreeSet<Option<String>>> {
    let mut stmt = db
        .conn
        .prepare("SELECT role FROM postgres_database_objects WHERE app = ?1 AND database = ?2")?;
    let rows = stmt.query_map(params![app, database], |row| row.get::<_, String>(0))?;
    rows.map(|role| role.map(|r| (r != OWNER).then_some(r)))
        .collect()
}

/// Record, in the caller's transaction, that the database and `roles` are
/// `app`'s Postgres database's on its cluster, before the statements that
/// create them run. The owner role is `None`.
// spec: PGDA#readiness
pub fn record_objects<'a>(
    db: &Db,
    app: &AppName,
    database: &str,
    roles: impl IntoIterator<Item = &'a Option<String>>,
) -> rusqlite::Result<()> {
    for role in roles {
        db.conn.execute(
            "INSERT INTO postgres_database_objects (app, database, role) VALUES (?1, ?2, ?3) \
             ON CONFLICT DO NOTHING",
            params![app, database, role.as_deref().unwrap_or(OWNER)],
        )?;
    }
    Ok(())
}

/// Forget the objects recorded for `app`'s Postgres database.
// spec: PGDA#removing-a-mapping
pub fn forget_objects(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM postgres_database_objects WHERE app = ?1 AND database = ?2",
        params![app, database],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::postgres::clusters::{self, ClusterRecord};

    fn db() -> Db {
        let db = Db::open_in_memory().expect("the database opens");
        for name in ["main", "other"] {
            clusters::insert(&db, &ClusterRecord::for_tests(name)).expect("inserts");
        }
        db
    }

    fn app() -> AppName {
        AppName::new("shop").expect("a valid app name")
    }

    fn cluster(name: &str) -> PostgresClusterName {
        PostgresClusterName::new(name).expect("a valid cluster name")
    }

    // spec: PGDA#mappings
    #[test]
    fn a_database_has_at_most_one_mapping() {
        let db = db();
        assert!(insert(&db, &app(), "orders", &cluster("main"), false).unwrap());
        assert!(!insert(&db, &app(), "orders", &cluster("other"), false).unwrap());
        let mapping = get(&db, &app(), "orders").unwrap().expect("mapped");
        assert_eq!(mapping.cluster, cluster("main"));
    }

    // spec: PGDA#remapping
    #[test]
    fn a_mapping_moves_to_another_cluster() {
        let db = db();
        insert(&db, &app(), "orders", &cluster("main"), false).unwrap();
        let before = get(&db, &app(), "orders").unwrap().expect("mapped");
        assert!(move_to(&db, &app(), "orders", &cluster("other")).unwrap());
        let mapping = get(&db, &app(), "orders").unwrap().expect("mapped");
        assert_eq!(mapping.cluster, cluster("other"));
        assert!(mapping.adopted && mapping.adopting);
        assert!(!move_to(&db, &app(), "missing", &cluster("other")).unwrap());

        // Putting it back says what it was, so an undone remapping does not
        // leave the record claiming a takeover.
        put_back(&db, &before).unwrap();
        assert_eq!(get(&db, &app(), "orders").unwrap(), Some(before));
    }

    // spec: PGDA#removing-a-mapping
    #[test]
    fn removing_a_mapping_forgets_its_objects() {
        let db = db();
        insert(&db, &app(), "orders", &cluster("main"), false).unwrap();
        record_objects(&db, &app(), "orders", &[None, Some("reporting".to_owned())]).unwrap();
        assert_eq!(objects(&db, &app(), "orders").unwrap().len(), 2);
        assert!(remove(&db, &app(), "orders").unwrap());
        assert!(objects(&db, &app(), "orders").unwrap().is_empty());
        assert!(get(&db, &app(), "orders").unwrap().is_none());
    }

    // spec: PGCL#cluster-deletion
    #[test]
    fn mappings_to_a_cluster_are_listed_by_app_and_database() {
        let db = db();
        insert(&db, &app(), "orders", &cluster("main"), false).unwrap();
        insert(&db, &app(), "audit", &cluster("main"), false).unwrap();
        insert(&db, &app(), "cache", &cluster("other"), false).unwrap();
        let named = describe(&to_cluster(&db, &cluster("main")).unwrap());
        assert_eq!(named, "shop/audit, shop/orders");
    }

    // spec: PGCL#cluster-deletion
    #[test]
    fn a_cluster_a_mapping_names_cannot_be_deleted_from_under_it() {
        let db = db();
        insert(&db, &app(), "orders", &cluster("main"), false).unwrap();
        assert!(clusters::delete(&db, &cluster("main")).is_err());
    }
}
