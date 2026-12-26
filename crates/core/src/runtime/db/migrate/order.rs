//! Whether the order migrations merged in matters.
//!
//! A migration can merge after one with a later timestamp. A new database runs
//! the two by name, and one that already existed runs them as they merged, so
//! the two orders have to leave the same schema.

use std::collections::BTreeMap;

use rusqlite::{Connection, Result as SqlResult};

use super::{MIGRATIONS, Migration};

/// How the schema differs between running `migrations` by name and running
/// those named in `base` first.
fn difference(migrations: &[Migration], base: &[&str]) -> Result<(), String> {
    let (merged, new): (Vec<_>, Vec<_>) = migrations.iter().partition(|m| base.contains(&m.name));
    let Some(last) = merged.last() else {
        return Ok(());
    };
    let early: Vec<_> = new
        .iter()
        .map(|m| m.name)
        .filter(|name| *name < last.name)
        .collect();
    if early.is_empty() {
        return Ok(());
    }

    let by_name = schema_after(migrations.iter())
        .map_err(|e| format!("running the migrations by name, {e}"))?;
    let advice = format!(
        "Rename {} with a later timestamp, and have it allow for what has merged since.",
        early.join(", ")
    );
    let as_merged = schema_after(merged.into_iter().chain(new))
        .map_err(|e| format!("running the base branch's migrations first, {e}\n{advice}"))?;

    let differing: Vec<_> = by_name
        .keys()
        .chain(as_merged.keys().filter(|k| !by_name.contains_key(*k)))
        .filter(|k| by_name.get(*k) != as_merged.get(*k))
        .map(String::as_str)
        .collect();
    if differing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "new and existing databases would differ in: {}\n{advice}",
        differing.join(", ")
    ))
}

fn schema_after<'m>(
    migrations: impl Iterator<Item = &'m Migration>,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    for m in migrations {
        conn.execute_batch(m.sql)
            .and_then(|()| m.run.map_or(Ok(()), |run| run(&conn)))
            .map_err(|e| format!("{} failed: {e}", m.name))?;
    }
    Ok(schema(&conn).unwrap())
}

/// What describes each object, leaving out the order of a table's columns.
///
/// Two branches that each add a column to one table leave its columns in a
/// different order either way round, and nothing reads columns by position.
fn schema(conn: &Connection) -> SqlResult<BTreeMap<String, Vec<String>>> {
    let objects: Vec<(String, String, String)> = conn
        .prepare("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<SqlResult<_>>()?;
    objects
        .into_iter()
        .map(|(kind, name, sql)| {
            let mut words = words(&sql);
            if kind == "table" {
                // The words cover the constraints, and the columns say which
                // word belongs to which.
                words.sort();
                words.extend(columns(conn, &name)?);
            }
            Ok((format!("{kind} {name}"), words))
        })
        .collect()
}

fn columns(conn: &Connection, table: &str) -> SqlResult<Vec<String>> {
    conn.prepare(
        "SELECT name, type, \"notnull\", dflt_value, pk, hidden
         FROM pragma_table_xinfo(?1) ORDER BY name",
    )?
    .query_map([table], |r| {
        Ok(format!(
            "{} {} {} {:?} {} {}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?
    .collect()
}

/// The words and the punctuation of `sql`, without spacing or the quotes that
/// SQLite adds to the name of a renamed table.
fn words(sql: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in sql.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if !c.is_whitespace() && c != '"' {
            words.push(c.into());
        }
    }
    words.extend(Some(word).filter(|w| !w.is_empty()));
    words
}

/// `SEEDLING_BASE_MIGRATIONS` names the base branch's migrations, separated by
/// spaces. `etc/ci/check-migration-order.sh` sets it and runs this.
#[test]
#[ignore = "run by etc/ci/check-migration-order.sh, which names the base branch's migrations"]
fn migrations_leave_one_schema_in_either_order() {
    let base = std::env::var("SEEDLING_BASE_MIGRATIONS")
        .expect("SEEDLING_BASE_MIGRATIONS should name the base branch's migrations");
    let base: Vec<_> = base.split_whitespace().collect();
    if let Err(e) = difference(MIGRATIONS, &base) {
        panic!("{e}");
    }
}

const fn sql(name: &'static str, sql: &'static str) -> Migration {
    Migration {
        name,
        sql,
        run: None,
    }
}

const TABLE: Migration = sql("1-table", "CREATE TABLE t (a INTEGER, b TEXT);");
const REBUILD: &str = "CREATE TABLE t_new (a INTEGER NOT NULL, b TEXT);
     INSERT INTO t_new (a, b) SELECT a, b FROM t;
     DROP TABLE t;
     ALTER TABLE t_new RENAME TO t;";

/// The difference where `new` merges after `merged` but sorts before it.
fn merging_late(new: &'static str, merged: &'static str) -> Result<(), String> {
    difference(
        &[TABLE, sql("2-new", new), sql("3-merged", merged)],
        &["1-table", "3-merged"],
    )
}

#[test]
fn unrelated_migrations_pass() {
    merging_late("CREATE TABLE x (a);", "CREATE TABLE y (a);").unwrap();
}

#[test]
fn columns_added_to_one_table_pass() {
    merging_late(
        "ALTER TABLE t ADD COLUMN c TEXT CHECK (c <> '');",
        "ALTER TABLE t ADD COLUMN d INTEGER NOT NULL DEFAULT 0;",
    )
    .unwrap();
}

#[test]
fn a_rebuild_that_loses_a_column_is_named() {
    let error = merging_late(REBUILD, "ALTER TABLE t ADD COLUMN c TEXT;").unwrap_err();
    assert!(error.contains("differ in: table t"), "{error}");
    assert!(error.contains("Rename 2-new"), "{error}");
}

#[test]
fn a_rebuild_that_loses_an_index_or_trigger_is_named() {
    let error = merging_late(REBUILD, "CREATE INDEX t_a ON t (a);").unwrap_err();
    assert!(error.contains("differ in: index t_a"), "{error}");
    let error = merging_late(
        REBUILD,
        "CREATE TRIGGER t_ins AFTER INSERT ON t BEGIN DELETE FROM t WHERE a = 1; END;",
    )
    .unwrap_err();
    assert!(error.contains("differ in: trigger t_ins"), "{error}");
}

#[test]
fn a_different_check_constraint_is_named() {
    let error = merging_late(
        REBUILD,
        "CREATE TABLE t_new (a INTEGER NOT NULL, b TEXT, CHECK (a > 0));
         DROP TABLE t;
         ALTER TABLE t_new RENAME TO t;",
    )
    .unwrap_err();
    assert!(error.contains("differ in: table t"), "{error}");
}

#[test]
fn a_migration_that_fails_in_the_other_order_is_named() {
    let error = merging_late(
        "ALTER TABLE t ADD COLUMN c TEXT;",
        "ALTER TABLE t RENAME TO u;",
    )
    .unwrap_err();
    assert!(error.contains("2-new failed: no such table"), "{error}");
    assert!(error.contains("Rename 2-new"), "{error}");
}

#[test]
fn migrations_sorting_after_the_base_branchs_need_no_comparing() {
    difference(
        &[TABLE, sql("2-merged", "SELECT 1;"), sql("3-new", REBUILD)],
        &["1-table", "2-merged"],
    )
    .unwrap();
}
