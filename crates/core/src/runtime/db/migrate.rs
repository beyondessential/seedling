//! Bringing the runtime's own database up to date as it is opened.
//!
//! Each file in `migrations/` is one migration, named by when it was created
//! and what it does. The build collects them, so adding one edits nothing
//! another branch would also edit.

use std::sync::Once;

use rusqlite::{Connection, Result as SqlResult, Transaction, TransactionBehavior, params};
use snafu::{ResultExt, Snafu};

use super::numbered;

#[cfg(test)]
mod files;
#[cfg(test)]
mod order;

struct Migration {
    name: &'static str,
    sql: &'static str,
    /// What the SQL alone cannot do, run after it.
    run: Option<fn(&Connection) -> SqlResult<()>>,
}

// `MIGRATIONS`, in the order they are applied.
include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// What the numbered migrations left, as one migration.
const BASELINE: &str = "00000000000000-baseline";

const RUNNING: &str = env!("CARGO_PKG_VERSION");

/// A migration the database has received.
#[derive(Debug, Clone)]
pub struct Received {
    name: String,
    applied_by: String,
}

#[derive(Debug, Snafu)]
pub enum MigrateError {
    #[snafu(display("cannot read which migrations the database has received: {source}"))]
    Unreadable { source: rusqlite::Error },

    #[snafu(display(
        "database migration {name} failed, and the database was left as it was: {source}"
    ))]
    Failed {
        name: String,
        source: rusqlite::Error,
    },

    #[snafu(display(
        "the database has received migrations that Seedling {RUNNING} does not have: {}",
        describe(received)
    ))]
    Unknown { received: Vec<Received> },

    #[snafu(display(
        "the database's numbered migrations are not those of a Seedling release \
         (not expected: {extra:?}, missing: {missing:?}), so it cannot be converted"
    ))]
    Numbered { extra: Vec<i64>, missing: Vec<i64> },

    #[snafu(context(false), display("{source}"))]
    Database { source: rusqlite::Error },
}

fn describe(received: &[Received]) -> String {
    received
        .iter()
        .map(|r| format!("{} (applied by Seedling {})", r.name, r.applied_by))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What to do with a database holding a migration this build does not have.
#[derive(Clone, Copy)]
enum OnUnknown {
    Refuse,
    Warn,
}

// spec: INFRA#database-migrations
/// Development builds from many branches share one database, and a branch often
/// lacks a migration another has applied.
const ON_UNKNOWN: OnUnknown = if cfg!(debug_assertions) {
    OnUnknown::Warn
} else {
    OnUnknown::Refuse
};

pub(super) fn migrate(conn: &Connection) -> Result<(), MigrateError> {
    apply(conn, MIGRATIONS, ON_UNKNOWN)
}

#[cfg(test)]
pub(super) fn migrate_before(conn: &Connection, name: &str) -> Result<(), MigrateError> {
    let at = MIGRATIONS
        .iter()
        .position(|m| m.name == name)
        .expect("the migration should be one this build has");
    apply(conn, &MIGRATIONS[..at], ON_UNKNOWN)
}

fn apply(
    conn: &Connection,
    migrations: &[Migration],
    on_unknown: OnUnknown,
) -> Result<(), MigrateError> {
    // Most opens find nothing to do, and take no write lock to learn it.
    if let Some(received) = received(conn)? {
        check_known(&received, migrations, on_unknown)?;
        if outstanding(&received, migrations).next().is_none() {
            return Ok(());
        }
    }

    // Read again under the lock, since another connection may have applied
    // them in between.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let received = match received(&tx)? {
        Some(received) => received,
        None => convert_numbered(&tx)?,
    };
    check_known(&received, migrations, on_unknown)?;
    // spec: INFRA#database-migrations
    for m in outstanding(&received, migrations) {
        tx.execute_batch(m.sql)
            .and_then(|()| m.run.map_or(Ok(()), |run| run(&tx)))
            .and_then(|()| record(&tx, m.name))
            .context(FailedSnafu { name: m.name })?;
        tracing::info!(migration = m.name, "applied database migration");
    }
    tx.commit()?;
    Ok(())
}

/// The migrations the database has received, or `None` where it has never
/// recorded any.
fn received(conn: &Connection) -> Result<Option<Vec<Received>>, MigrateError> {
    let read = || {
        let recorded: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'migrations')",
            [],
            |r| r.get(0),
        )?;
        if !recorded {
            return Ok(None);
        }
        conn.prepare("SELECT name, applied_by FROM migrations ORDER BY name")?
            .query_map([], |r| {
                Ok(Received {
                    name: r.get(0)?,
                    applied_by: r.get(1)?,
                })
            })?
            .collect::<SqlResult<_>>()
            .map(Some)
    };
    read().context(UnreadableSnafu)
}

fn outstanding<'m>(
    received: &[Received],
    migrations: &'m [Migration],
) -> impl Iterator<Item = &'m Migration> {
    migrations
        .iter()
        .filter(|m| !received.iter().any(|r| r.name == m.name))
}

// spec: INFRA#database-migrations
fn check_known(
    received: &[Received],
    migrations: &[Migration],
    on_unknown: OnUnknown,
) -> Result<(), MigrateError> {
    let unknown: Vec<Received> = received
        .iter()
        .filter(|r| !migrations.iter().any(|m| m.name == r.name))
        .cloned()
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let error = MigrateError::Unknown { received: unknown };
    match on_unknown {
        OnUnknown::Refuse => Err(error),
        OnUnknown::Warn => {
            // The daemon opens the database for every operation.
            static WARNED: Once = Once::new();
            WARNED.call_once(|| {
                tracing::warn!("{error}; starting anyway, as this is a development build");
            });
            Ok(())
        }
    }
}

/// Finish the numbered migrations and record what they left as the baseline.
fn convert_numbered(conn: &Connection) -> Result<Vec<Received>, MigrateError> {
    numbered::apply(conn, None)?;
    numbered::verify(conn)?;
    conn.execute_batch(
        "DROP TABLE schema_version;
         CREATE TABLE migrations (
             name       TEXT PRIMARY KEY NOT NULL,
             applied_at TEXT NOT NULL,
             applied_by TEXT NOT NULL
         );",
    )?;
    record(conn, BASELINE)?;
    Ok(vec![Received {
        name: BASELINE.to_owned(),
        applied_by: RUNNING.to_owned(),
    }])
}

fn record(conn: &Connection, name: &str) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO migrations (name, applied_at, applied_by) VALUES (?1, ?2, ?3)",
        params![name, jiff::Timestamp::now().to_string(), RUNNING],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
