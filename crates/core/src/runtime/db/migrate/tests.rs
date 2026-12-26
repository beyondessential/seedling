use std::path::Path;

use super::*;
use crate::runtime::db::Db;

const EXISTING: Migration = sql(BASELINE, "CREATE TABLE existing (a TEXT);");
const FIRST: Migration = sql("20270101000000-first", "CREATE TABLE first (a TEXT);");
const SECOND: Migration = sql("20270102000000-second", "CREATE TABLE second (a TEXT);");
const THIRD: Migration = sql("20270103000000-third", "CREATE TABLE third (a TEXT);");
const BROKEN: Migration = sql(
    "20270104000000-broken",
    "CREATE TABLE broken (a TEXT); INSERT INTO nowhere VALUES (1);",
);

const fn sql(name: &'static str, sql: &'static str) -> Migration {
    Migration {
        name,
        sql,
        run: None,
    }
}

/// A connection whose waits for a lock fail at once.
fn connect(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    conn
}

/// A database past the numbered migrations that has received `migrations`.
fn database(migrations: &[Migration]) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    begin(&conn);
    apply(&conn, migrations, OnUnknown::Refuse).unwrap();
    conn
}

/// Give an empty database its record of migrations, with nothing in it.
fn begin(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE migrations (
             name       TEXT PRIMARY KEY NOT NULL,
             applied_at TEXT NOT NULL,
             applied_by TEXT NOT NULL
         );",
    )
    .unwrap();
}

/// The names recorded, in the order they were applied.
fn names(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT name FROM migrations ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<SqlResult<_>>()
        .unwrap()
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |r| r.get(0),
    )
    .unwrap()
}

/// Everything in the database, to tell whether anything changed.
fn contents(conn: &Connection) -> Vec<String> {
    let objects: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<SqlResult<_>>()
        .unwrap();
    let mut contents = Vec::new();
    for (kind, name, sql) in objects {
        contents.push(format!("{kind} {name}: {sql:?}"));
        if kind != "table" {
            continue;
        }
        let mut rows = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let width = rows.column_count();
        let mut rows: Vec<String> = rows
            .query_map([], |r| {
                (0..width)
                    .map(|i| r.get::<_, rusqlite::types::Value>(i))
                    .collect::<SqlResult<Vec<_>>>()
            })
            .unwrap()
            .map(|row| format!("{name}: {:?}", row.unwrap()))
            .collect();
        rows.sort();
        contents.extend(rows);
    }
    contents
}

// spec: INFRA#database-migrations
#[test]
fn a_new_database_records_every_migration_with_a_time_and_a_version() {
    let db = Db::open_in_memory().unwrap();
    let recorded: Vec<(String, String, String)> = db
        .conn
        .prepare("SELECT name, applied_at, applied_by FROM migrations ORDER BY name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<SqlResult<_>>()
        .unwrap();
    assert!(
        recorded
            .iter()
            .map(|r| &*r.0)
            .eq(MIGRATIONS.iter().map(|m| m.name))
    );
    for (_, at, by) in recorded {
        at.parse::<jiff::Timestamp>().unwrap();
        assert_eq!(by, RUNNING);
    }
    assert!(!has_table(&db.conn, "schema_version"));
}

#[test]
fn an_up_to_date_database_opens_while_another_connection_is_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seedling.db");
    let conn = connect(&path);
    migrate(&conn).unwrap();

    let writer = connect(&path);
    writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
    migrate(&conn).expect("with nothing to apply, it should need no write lock");
}

// spec: INFRA#database-migrations
#[test]
fn outstanding_migrations_apply_by_name_even_before_one_already_received() {
    let conn = database(&[EXISTING, SECOND]);
    apply(&conn, &[EXISTING, FIRST, SECOND, THIRD], OnUnknown::Refuse).unwrap();
    assert_eq!(
        names(&conn),
        [BASELINE, SECOND.name, FIRST.name, THIRD.name]
    );
    assert!(has_table(&conn, "first") && has_table(&conn, "third"));
}

// spec: INFRA#database-migrations
#[test]
fn a_failure_undoes_every_migration_of_the_run_and_is_named() {
    let conn = database(&[EXISTING]);
    let before = contents(&conn);
    let error = apply(&conn, &[EXISTING, FIRST, BROKEN], OnUnknown::Refuse).unwrap_err();
    assert!(error.to_string().contains(BROKEN.name), "{error}");
    assert!(
        error.to_string().contains("no such table: nowhere"),
        "{error}"
    );
    assert_eq!(contents(&conn), before);
}

#[test]
fn rust_runs_after_its_sql_and_is_undone_with_it() {
    const RUST: Migration = Migration {
        name: "20270105000000-rust",
        sql: "CREATE TABLE filled (a TEXT);",
        run: Some(|conn| conn.execute_batch("INSERT INTO filled VALUES ('from Rust');")),
    };
    const FAILING: Migration = Migration {
        name: "20270106000000-failing",
        sql: "CREATE TABLE emptied (a TEXT);",
        run: Some(|conn| conn.execute_batch("INSERT INTO nowhere VALUES (1);")),
    };
    let conn = database(&[EXISTING]);
    let before = contents(&conn);
    apply(&conn, &[EXISTING, RUST, FAILING], OnUnknown::Refuse).unwrap_err();
    assert_eq!(contents(&conn), before);

    apply(&conn, &[EXISTING, RUST], OnUnknown::Refuse).unwrap();
    let filled: String = conn
        .query_row("SELECT a FROM filled", [], |r| r.get(0))
        .unwrap();
    assert_eq!(filled, "from Rust");
}

#[test]
fn connections_opening_together_apply_each_migration_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seedling.db");
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                let conn = Connection::open(&path).unwrap();
                conn.busy_timeout(std::time::Duration::from_secs(30))
                    .unwrap();
                start.wait();
                migrate(&conn).unwrap();
            });
        }
    });
    let conn = connect(&path);
    assert!(names(&conn).iter().eq(MIGRATIONS.iter().map(|m| m.name)));
}

// spec: INFRA#database-migrations
#[test]
fn an_unreadable_record_is_an_error() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE migrations (something_else TEXT);")
        .unwrap();
    let before = contents(&conn);
    let error = migrate(&conn).unwrap_err();
    assert!(matches!(error, MigrateError::Unreadable { .. }), "{error}");
    assert_eq!(contents(&conn), before);
}

// spec: INFRA#database-migrations
#[test]
fn a_released_build_refuses_a_migration_it_does_not_have() {
    let conn = database(&[EXISTING, SECOND]);
    conn.execute(
        "UPDATE migrations SET applied_by = '99.1.2' WHERE name = ?1",
        [SECOND.name],
    )
    .unwrap();
    let before = contents(&conn);
    let error = apply(&conn, &[EXISTING, FIRST], OnUnknown::Refuse)
        .unwrap_err()
        .to_string();
    for part in [SECOND.name, "99.1.2", RUNNING] {
        assert!(error.contains(part), "{part} should be in: {error}");
    }
    assert_eq!(contents(&conn), before);
}

// spec: INFRA#database-migrations
#[test]
fn a_development_build_opens_with_one_and_applies_its_own() {
    let conn = database(&[EXISTING, SECOND]);
    apply(&conn, &[EXISTING, FIRST], OnUnknown::Warn).unwrap();
    assert_eq!(names(&conn), [BASELINE, SECOND.name, FIRST.name]);
}

#[test]
fn a_database_can_be_opened_as_it_was_before_a_migration() {
    let last = MIGRATIONS.last().unwrap();
    let db = Db::open_in_memory_before(last.name).unwrap();
    db.finish_migrations().unwrap();
    assert!(names(&db.conn).iter().any(|name| name == last.name));
}

/// The numbered migrations, and what becomes of them. This goes with
/// `numbered`.
mod conversion {
    use super::*;

    const NUMBERED_LAST: i64 = 102;

    fn numbered(last: i64) -> Connection {
        Db::open_in_memory_through(last).unwrap().conn
    }

    #[test]
    fn a_database_part_way_through_the_numbered_migrations_is_finished_and_converted() {
        let conn = numbered(90);
        conn.execute(
            "INSERT INTO allowed_registries (registry) VALUES ('registry.example')",
            [],
        )
        .unwrap();
        apply(&conn, &[EXISTING, FIRST], OnUnknown::Refuse).unwrap();
        assert_eq!(names(&conn), [BASELINE, FIRST.name]);
        assert!(!has_table(&conn, "schema_version"));
        // v102 ran, and the baseline's own SQL did not.
        assert!(has_table(&conn, "postgres_held_databases"));
        assert!(!has_table(&conn, "existing"));
        let kept: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM allowed_registries WHERE registry = 'registry.example'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn converting_changes_only_the_record_of_migrations() {
        let conn = numbered(NUMBERED_LAST);
        let but_the_record = |conn: &Connection| -> Vec<String> {
            contents(conn)
                .into_iter()
                .filter(|line| {
                    ![
                        "schema_version",
                        "table migrations",
                        "migrations:",
                        "sqlite_autoindex_migrations",
                    ]
                    .iter()
                    .any(|record| line.contains(record))
                })
                .collect()
        };
        let before = but_the_record(&conn);
        apply(&conn, &[EXISTING], OnUnknown::Refuse).unwrap();
        assert_eq!(but_the_record(&conn), before);
    }

    #[test]
    fn a_database_that_ran_an_unmerged_number_is_refused() {
        let conn = numbered(NUMBERED_LAST);
        conn.execute(
            "INSERT INTO schema_version (version, migrated_at, hash) VALUES (103, 't', 'h')",
            [],
        )
        .unwrap();
        let before = contents(&conn);
        let error = migrate(&conn).unwrap_err();
        assert!(
            matches!(&error, MigrateError::Numbered { extra, missing }
                if *extra == [103] && missing.is_empty()),
            "{error}"
        );
        assert_eq!(contents(&conn), before);
    }

    #[test]
    fn a_database_missing_a_number_below_its_latest_is_refused() {
        let conn = numbered(NUMBERED_LAST);
        conn.execute("DELETE FROM schema_version WHERE version = 57", [])
            .unwrap();
        let error = migrate(&conn).unwrap_err();
        assert!(
            matches!(&error, MigrateError::Numbered { extra, missing }
                if extra.is_empty() && *missing == [57]),
            "{error}"
        );
    }

    #[test]
    #[should_panic(expected = "Migration 102 has been tampered with")]
    fn a_database_that_ran_another_migration_under_a_number_is_refused() {
        let conn = numbered(NUMBERED_LAST);
        conn.execute(
            "UPDATE schema_version SET hash = 'another' WHERE version = 102",
            [],
        )
        .unwrap();
        let _ = migrate(&conn);
    }

    /// What an earlier release leaves where its first start failed.
    #[test]
    fn an_empty_numbered_record_is_a_new_database() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_version (version INTEGER NOT NULL, migrated_at TEXT, hash TEXT);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        assert!(names(&conn).iter().eq(MIGRATIONS.iter().map(|m| m.name)));
    }

    /// Such a release creates its own empty record before it fails, so rolling
    /// back past the conversion leaves both.
    #[test]
    fn a_converted_database_opens_after_an_earlier_release_tried_to() {
        let conn = numbered(NUMBERED_LAST);
        apply(&conn, &[EXISTING], OnUnknown::Refuse).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_version (version INTEGER NOT NULL, migrated_at TEXT, hash TEXT);",
        )
        .unwrap();
        apply(&conn, &[EXISTING, FIRST], OnUnknown::Refuse).unwrap();
        assert_eq!(names(&conn), [BASELINE, FIRST.name]);
    }

    #[test]
    fn a_failure_while_converting_leaves_the_numbered_record_for_the_next_try() {
        let conn = numbered(90);
        let before = contents(&conn);
        apply(&conn, &[EXISTING, BROKEN], OnUnknown::Refuse).unwrap_err();
        assert_eq!(contents(&conn), before);
        assert!(!has_table(&conn, "migrations"));

        apply(&conn, &[EXISTING], OnUnknown::Refuse).unwrap();
        assert_eq!(names(&conn), [BASELINE]);
    }

    /// New databases start from the baseline once the numbered migrations go.
    #[test]
    fn the_baseline_is_what_the_numbered_migrations_leave() {
        let record =
            |line: &String| line.contains("schema_version") || line.contains("sqlite_sequence");
        let mut left = contents(&numbered(NUMBERED_LAST));
        left.retain(|line| !record(line));

        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        assert_eq!(MIGRATIONS[0].name, BASELINE);
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        let mut baseline = contents(&conn);
        baseline.retain(|line| !record(line));

        for line in &left {
            assert!(baseline.contains(line), "the baseline lacks {line}");
        }
        for line in &baseline {
            assert!(left.contains(line), "only the baseline has {line}");
        }
    }
}
