//! Bringing a database up to date as it is opened.
//!
//! Each file in `migrations/` is one migration of the runtime's own database,
//! named by when it was created and what it does. The build collects them, so
//! adding one edits nothing another branch would also edit. The mesh process
//! has migrations of its own for its own database, and applies them with
//! [`bring_up_to_date`] as the runtime does.

use std::sync::Once;

use rusqlite::{Connection, Result as SqlResult, Transaction, TransactionBehavior, params};
use snafu::{ResultExt, Snafu};

use super::numbered;

#[cfg(test)]
mod files;
#[cfg(test)]
mod order;
#[cfg(test)]
mod order_tests;

pub struct Migration {
    pub name: &'static str,
    pub sql: &'static str,
    /// What the SQL alone cannot do, run after it.
    pub run: Option<fn(&Connection) -> SqlResult<()>>,
}

// `MIGRATIONS`, in the order they are applied.
include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// What the numbered migrations left, as one migration.
const BASELINE: &str = "00000000000000-baseline";

/// The version of Seedling that is running.
pub const RUNNING: &str = env!("CARGO_PKG_VERSION");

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
        "database migration {name} failed, and the database was left as it was: {}",
        cause(source)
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

/// What went wrong, without the whole of the SQL that it went wrong in.
fn cause(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        other => other.to_string(),
    }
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
pub enum OnUnknown {
    Refuse,
    Warn,
}

// spec: INFRA#database-migrations
/// Development builds from many branches share one database, and a branch often
/// lacks a migration another has applied.
pub const ON_UNKNOWN: OnUnknown = if cfg!(debug_assertions) {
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
    bring_up_to_date(conn, migrations, on_unknown, convert_numbered)
}

/// Apply every one of `migrations` that the database has not received, or none
/// of them. `unrecorded` makes the record of them in a database that has none,
/// and gives what is then in it.
pub fn bring_up_to_date(
    conn: &Connection,
    migrations: &[Migration],
    on_unknown: OnUnknown,
    unrecorded: fn(&Connection) -> Result<Vec<Received>, MigrateError>,
) -> Result<(), MigrateError> {
    // Most opens find nothing to do, and take no write lock to learn it.
    let known = received(conn)?;
    if let Some(received) = &known {
        check_known(received, migrations, on_unknown)?;
    }
    let names: Vec<_> = outstanding(known.as_deref().unwrap_or_default(), migrations)
        .map(|m| m.name)
        .collect();
    if known.is_some() && names.is_empty() {
        return Ok(());
    }
    let all = || FailedSnafu {
        name: names.join(", "),
    };

    // Read again under the lock, since another connection may have applied
    // them in between.
    let tx =
        Transaction::new_unchecked(conn, TransactionBehavior::Immediate).with_context(|_| all())?;
    let received = match received(&tx)? {
        Some(received) => received,
        None => unrecorded(&tx)?,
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
    tx.commit().with_context(|_| all())?;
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

/// Give a database with no record of migrations an empty one.
pub fn begin_record(conn: &Connection) -> Result<Vec<Received>, MigrateError> {
    conn.execute_batch(
        "CREATE TABLE migrations (
             name       TEXT PRIMARY KEY NOT NULL,
             applied_at TEXT NOT NULL,
             applied_by TEXT NOT NULL
         );",
    )?;
    Ok(Vec::new())
}

/// Finish the numbered migrations and record what they left as the baseline.
fn convert_numbered(conn: &Connection) -> Result<Vec<Received>, MigrateError> {
    numbered::apply(conn, None)?;
    numbered::verify(conn)?;
    conn.execute_batch("DROP TABLE schema_version;")?;
    begin_record(conn)?;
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
