use super::{Migration, order::difference};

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
