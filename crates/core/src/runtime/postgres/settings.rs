//! The records the tuning reads: the operator's Postgres budget and each
//! cluster's setting overrides.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use seedling_protocol::names::PostgresClusterName;

use super::tuning::OperatorBudget;
use crate::runtime::db::Db;

/// What an operator has set of the host's Postgres budget.
// spec: PGCL#resource-parts
pub fn budget(db: &Db) -> rusqlite::Result<OperatorBudget> {
    Ok(db
        .conn
        .query_row(
            "SELECT memory, processors FROM postgres_budget WHERE id = 1",
            [],
            |row| {
                let memory: Option<i64> = row.get(0)?;
                let memory = memory.map(u64::try_from).transpose().map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Integer,
                        Box::new(e),
                    )
                })?;
                Ok(OperatorBudget {
                    memory,
                    processors: row.get(1)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

/// Record what an operator has set of the host's Postgres budget.
// spec: PGCL#resource-parts
pub fn set_budget(db: &Db, budget: OperatorBudget) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO postgres_budget (id, memory, processors) VALUES (1, ?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET memory = excluded.memory, processors = excluded.processors",
        params![
            budget.memory.map(|m| i64::try_from(m).unwrap_or(i64::MAX)),
            budget.processors
        ],
    )?;
    Ok(())
}

/// The cluster's setting overrides, by setting name.
// spec: PGCL#overrides
pub fn overrides(
    db: &Db,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut stmt = db
        .conn
        .prepare("SELECT setting, value FROM postgres_cluster_overrides WHERE cluster = ?1")?;
    stmt.query_map([cluster], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Every cluster's setting overrides, by cluster name then setting name.
pub fn all_overrides(
    db: &Db,
) -> rusqlite::Result<BTreeMap<PostgresClusterName, BTreeMap<String, String>>> {
    let mut stmt = db
        .conn
        .prepare("SELECT cluster, setting, value FROM postgres_cluster_overrides")?;
    let mut out: BTreeMap<PostgresClusterName, BTreeMap<String, String>> = BTreeMap::new();
    for row in stmt.query_map([], |row| {
        Ok((
            row.get::<_, PostgresClusterName>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })? {
        let (cluster, setting, value) = row?;
        out.entry(cluster).or_default().insert(setting, value);
    }
    Ok(out)
}

/// Set the overrides in `set` and remove those named in `unset`.
// spec: PGCL#overrides
pub fn change_overrides(
    db: &Db,
    cluster: &PostgresClusterName,
    set: &BTreeMap<String, String>,
    unset: &[String],
) -> rusqlite::Result<()> {
    for (setting, value) in set {
        db.conn.execute(
            "INSERT INTO postgres_cluster_overrides (cluster, setting, value) VALUES (?1, ?2, ?3) \
             ON CONFLICT(cluster, setting) DO UPDATE SET value = excluded.value",
            params![cluster, setting, value],
        )?;
    }
    for setting in unset {
        db.conn.execute(
            "DELETE FROM postgres_cluster_overrides WHERE cluster = ?1 AND setting = ?2",
            params![cluster, setting],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::postgres::clusters::{self, ClusterRecord};

    #[test]
    fn no_budget_row_takes_every_default() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(budget(&db).unwrap(), OperatorBudget::default());
        let set = OperatorBudget {
            memory: Some(1 << 30),
            processors: None,
        };
        set_budget(&db, set).unwrap();
        assert_eq!(budget(&db).unwrap(), set);
    }

    #[test]
    fn overrides_go_with_their_cluster() {
        let db = Db::open_in_memory().unwrap();
        let record = ClusterRecord::for_tests("main");
        clusters::insert(&db, &record).unwrap();
        let set = BTreeMap::from([
            ("work_mem".to_owned(), "64MB".to_owned()),
            ("jit".to_owned(), "on".to_owned()),
        ]);
        change_overrides(&db, &record.name, &set, &[]).unwrap();
        change_overrides(&db, &record.name, &BTreeMap::new(), &["jit".to_owned()]).unwrap();
        assert_eq!(
            overrides(&db, &record.name).unwrap(),
            BTreeMap::from([("work_mem".to_owned(), "64MB".to_owned())])
        );
        clusters::delete(&db, &record.name).unwrap();
        assert!(all_overrides(&db).unwrap().is_empty());
    }
}
