use rusqlite::Result;
use seedling_core::runtime::db::migrate::RUNNING;

use super::*;

fn recorded(connection: &Connection) -> Vec<(String, String, String)> {
    connection
        .prepare("SELECT name, applied_at, applied_by FROM migrations ORDER BY name")
        .unwrap()
        .query_map([], |row| row.try_into())
        .unwrap()
        .collect::<Result<_>>()
        .unwrap()
}

// spec: MPRC#mesh-state-migrations
#[test]
fn a_new_database_records_every_migration_and_receives_each_once() {
    let connection = Connection::open_in_memory().unwrap();
    migrate(&connection).unwrap();
    let first = recorded(&connection);
    let names = first.iter().map(|(name, ..)| name.as_str());
    assert!(names.eq(MIGRATIONS.iter().map(|migration| migration.name)));
    for (_, at, by) in &first {
        at.parse::<jiff::Timestamp>().unwrap();
        assert_eq!(by, RUNNING);
    }
    migrate(&connection).unwrap();
    assert_eq!(recorded(&connection), first);
}

// spec: MPRC#mesh-state-migrations
#[test]
fn a_database_that_a_migration_fails_on_is_left_as_it_was() {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch("CREATE TABLE identity (other TEXT);")
        .unwrap();
    let error = migrate(&connection).unwrap_err();
    assert!(error.to_string().contains(MIGRATIONS[0].name), "{error}");
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap();
    assert_eq!(tables, ["identity"]);
}
