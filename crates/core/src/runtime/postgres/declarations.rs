//! What apps' definitions declare of their Postgres databases, as recorded
//! from the latest successful evaluation.
//!
//! Readiness, mounts and connection sums read these records, never an app's
//! in-memory definition, so that a definition that fails to evaluate, or one a
//! breaker withholds, leaves them acting on what was last recorded.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::{AppName, PostgresClusterName};

use crate::defs::app::AppDef;
use crate::defs::postgres::Connections;
use crate::defs::resource::Resource;
use crate::runtime::{db::Db, postgres::mappings};

/// What one Postgres database's declaration says.
// spec: PGDA#declarations
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    /// Whether the latest successful evaluation declares the database. A
    /// database it stopped declaring keeps what was last recorded.
    pub declared: bool,
    pub min_major: u32,
    pub port: u16,
    pub connections: Connections,
    pub extensions: BTreeSet<String>,
    pub roles: BTreeSet<String>,
}

/// An app's recorded declarations, by the database's name in its definition.
pub type Declarations = BTreeMap<String, Declared>;

/// What `def` declares, for the databases it declares.
// spec: PGDA#declarations
pub fn declared_by(def: &AppDef) -> Declarations {
    def.resources
        .values()
        .filter_map(|resource| match resource {
            Resource::PostgresDatabase(db) => {
                let d = db.def.lock();
                Some((
                    db.name.to_string(),
                    Declared {
                        declared: true,
                        min_major: d.min_major,
                        port: d.port.get(),
                        connections: d.connections,
                        extensions: d.extensions.clone(),
                        roles: d.roles.clone(),
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

fn to_json(names: &BTreeSet<String>) -> String {
    serde_json::to_string(names).expect("a set of strings serialises")
}

fn from_json(text: &str) -> rusqlite::Result<BTreeSet<String>> {
    serde_json::from_str(text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Declared)> {
    let extensions: String = row.get("extensions")?;
    let roles: String = row.get("roles")?;
    Ok((
        row.get("database")?,
        Declared {
            declared: row.get::<_, i64>("declared")? != 0,
            min_major: row.get("min_major")?,
            port: row.get("port")?,
            connections: Connections {
                min: row.get("connections_min")?,
                max: row.get("connections_max")?,
            },
            extensions: from_json(&extensions)?,
            roles: from_json(&roles)?,
        },
    ))
}

const COLUMNS: &str = "database, declared, min_major, port, connections_min, connections_max, \
                       extensions, roles";

/// What is recorded for `app`.
// spec: PGDA#declarations
pub fn recorded(db: &Db, app: &AppName) -> rusqlite::Result<Declarations> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_database_declarations WHERE app = ?1"
    ))?;
    stmt.query_map([app], read_row)?.collect()
}

/// What is recorded for every app's databases, by app and the database's
/// name in that app's definition.
// spec: PGDA#declarations
pub fn all(db: &Db) -> rusqlite::Result<BTreeMap<(AppName, String), Declared>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT app, {COLUMNS} FROM postgres_database_declarations"
    ))?;
    let rows = stmt.query_map([], |row| {
        let app: AppName = row.get("app")?;
        let (database, declared) = read_row(row)?;
        Ok(((app, database), declared))
    })?;
    rows.collect()
}

/// The extensions that the databases mapped to `cluster`, and still declared
/// by their apps, declare.
// spec: PGDA#declarations
pub fn declared_on_cluster(
    db: &Db,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for (_, _, d) in on_cluster(db, cluster)? {
        if d.declared {
            out.extend(d.extensions);
        }
    }
    Ok(out)
}

/// What is recorded for each database mapped to `cluster`, by the app and the
/// database's name in its definition, read in one query. A mapping whose
/// declaration is not recorded is left out.
// spec: PGDA#declarations
pub fn on_cluster(
    db: &Db,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<Vec<(AppName, String, Declared)>> {
    let mut stmt = db.conn.prepare(
        "SELECT m.app AS mapped_app, d.database, d.declared, d.min_major, d.port, \
                d.connections_min, d.connections_max, d.extensions, d.roles \
         FROM postgres_database_mappings m \
         JOIN postgres_database_declarations d \
           ON d.app = m.app AND d.database = m.database \
         WHERE m.cluster = ?1 \
         ORDER BY m.app, m.database",
    )?;
    stmt.query_map([cluster], |row| {
        let app: AppName = row.get("mapped_app")?;
        let (database, declared) = read_row(row)?;
        Ok((app, database, declared))
    })?
    .collect()
}

/// What is recorded for the database `app` calls `database`.
// spec: PGDA#declarations
pub fn recorded_one(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<Option<Declared>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_database_declarations \
         WHERE app = ?1 AND database = ?2"
    ))?;
    let mut rows = stmt.query_map(rusqlite::params![app, database], read_row)?;
    rows.next().transpose().map(|row| row.map(|(_, d)| d))
}

/// Record `declared` as what `app` declares, in the caller's transaction:
/// each database it declares as declared, and each recorded one it no longer
/// declares kept as it was, marked not declared.
// spec: PGDA#declarations
pub fn record(db: &Db, app: &AppName, declared: &Declarations) -> rusqlite::Result<()> {
    for (database, d) in declared {
        db.conn.execute(
            "INSERT INTO postgres_database_declarations \
             (app, database, declared, min_major, port, connections_min, connections_max, \
              extensions, roles) \
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT (app, database) DO UPDATE SET \
             declared = 1, min_major = excluded.min_major, port = excluded.port, \
             connections_min = excluded.connections_min, \
             connections_max = excluded.connections_max, \
             extensions = excluded.extensions, roles = excluded.roles",
            rusqlite::params![
                app,
                database,
                d.min_major,
                d.port,
                d.connections.min,
                d.connections.max,
                to_json(&d.extensions),
                to_json(&d.roles),
            ],
        )?;
    }
    let mut stmt = db.conn.prepare(
        "SELECT database FROM postgres_database_declarations WHERE app = ?1 AND declared = 1",
    )?;
    let stale: Vec<String> = stmt
        .query_map([app], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for database in stale.into_iter().filter(|d| !declared.contains_key(d)) {
        db.conn.execute(
            "UPDATE postgres_database_declarations SET declared = 0 \
             WHERE app = ?1 AND database = ?2",
            rusqlite::params![app, database],
        )?;
    }
    Ok(())
}

/// Discard every declaration recorded for `app`.
// spec: PGDA#declarations
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM postgres_database_declarations WHERE app = ?1",
        [app],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open_in_memory().expect("the database opens")
    }

    fn app() -> AppName {
        AppName::new("shop").expect("a valid app name")
    }

    fn declared(max: u32) -> Declared {
        Declared {
            declared: true,
            min_major: 18,
            port: 5432,
            connections: Connections { min: 1, max },
            extensions: BTreeSet::from(["citext".to_owned()]),
            roles: BTreeSet::from(["reader".to_owned()]),
        }
    }

    // spec: PGDA#declarations
    #[test]
    fn a_recorded_declaration_reads_back() {
        let db = db();
        let wanted = Declarations::from([("main".to_owned(), declared(20))]);
        record(&db, &app(), &wanted).expect("records");
        assert_eq!(recorded(&db, &app()).expect("reads"), wanted);
    }

    // spec: PGDA#declarations
    #[test]
    fn recording_again_replaces_what_was_recorded() {
        let db = db();
        record(
            &db,
            &app(),
            &Declarations::from([("main".to_owned(), declared(20))]),
        )
        .expect("records");
        record(
            &db,
            &app(),
            &Declarations::from([("main".to_owned(), declared(40))]),
        )
        .expect("records");
        let read = recorded_one(&db, &app(), "main").expect("reads").unwrap();
        assert_eq!(read.connections.max, 40);
    }

    // spec: PGDA#declarations
    #[test]
    fn a_database_no_longer_declared_keeps_its_record_marked_so() {
        let db = db();
        record(
            &db,
            &app(),
            &Declarations::from([("main".to_owned(), declared(20))]),
        )
        .expect("records");
        record(&db, &app(), &Declarations::new()).expect("records");
        let read = recorded_one(&db, &app(), "main").expect("reads").unwrap();
        assert!(!read.declared);
        assert_eq!(read.connections.max, 20);
    }

    // spec: PGDA#declarations
    #[test]
    fn a_database_declared_again_is_declared_once_more() {
        let db = db();
        let wanted = Declarations::from([("main".to_owned(), declared(20))]);
        record(&db, &app(), &wanted).expect("records");
        record(&db, &app(), &Declarations::new()).expect("records");
        record(&db, &app(), &wanted).expect("records");
        assert_eq!(recorded(&db, &app()).expect("reads"), wanted);
    }

    // spec: PGDA#declarations
    #[test]
    fn deleting_an_app_discards_its_declarations() {
        let db = db();
        record(
            &db,
            &app(),
            &Declarations::from([("main".to_owned(), declared(20))]),
        )
        .expect("records");
        delete_app(&db, &app()).expect("deletes");
        assert!(recorded(&db, &app()).expect("reads").is_empty());
    }
}
