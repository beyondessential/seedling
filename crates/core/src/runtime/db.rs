use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, Result as SqlResult, types::Type};
use seedling_protocol::names::{ActionName, AppName};
use serde::{Serialize, de::DeserializeOwned};

pub mod migrate;
mod numbered;

pub use migrate::MigrateError;

// spec: HIST#durability
/// The daemon's database file within its data directory.
const DB_FILE: &str = "seedling.db";

/// Where the daemon's database lives, given its data directory.
///
/// The daemon's own files are addressed both ways: from the data directory it
/// was given, and from the database path recorded beside it. Both go through
/// here, so the two cannot drift apart and leave a component reading a file
/// another component writes elsewhere.
pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

/// The data directory holding the database at `db_path`, the inverse of
/// [`db_path`].
pub fn data_dir_of(db_path: &Path) -> &Path {
    db_path.parent().unwrap_or_else(|| Path::new("."))
}

pub struct Db {
    pub conn: Connection,
}

impl Db {
    // spec: INFRA#file-permissions
    pub fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        crate::runtime::private_files::prepare_private_database(path)?;
        let conn = Connection::open(path)?;

        // spec: INFRA#database
        conn.busy_timeout(Duration::from_secs(5))?;

        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        // Foreign keys are a connection-scoped pragma in SQLite and are off
        // by default. Enable them so REFERENCES clauses (currently only on
        // site-service tables; other tables will adopt them in a follow-up)
        // are actually enforced.
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, MigrateError> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Run `f` inside a savepoint, so its writes land together or not at all.
    ///
    /// Unlike a transaction a savepoint nests, so this holds whether or not
    /// the caller already has one open: inside a transaction the writes
    /// commit with it, outside one they commit on return.
    pub fn atomically<T>(&self, f: impl FnOnce(&Self) -> SqlResult<T>) -> SqlResult<T> {
        self.conn.execute_batch("SAVEPOINT atomically")?;
        let result = f(self).and_then(|v| {
            self.conn.execute_batch("RELEASE atomically")?;
            Ok(v)
        });
        if result.is_err()
            && let Err(e) = self
                .conn
                .execute_batch("ROLLBACK TO atomically; RELEASE atomically")
        {
            tracing::error!(error = %e, "failed to roll back savepoint");
        }
        result
    }

    fn migrate(&self) -> Result<(), MigrateError> {
        migrate::migrate(&self.conn)
    }

    /// A database as it was before the migration `name`, to exercise that
    /// migration against data written under the schema before it.
    #[cfg(test)]
    pub(crate) fn open_in_memory_before(name: &str) -> Result<Self, MigrateError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        migrate::migrate_before(&conn, name)?;
        Ok(Self { conn })
    }

    /// A database migrated only as far as the numbered migration `last`, by
    /// the runner that came before named migrations.
    #[cfg(test)]
    pub(crate) fn open_in_memory_through(last: i64) -> Result<Self, MigrateError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        numbered::apply(&conn, Some(last))?;
        Ok(Self { conn })
    }

    #[cfg(test)]
    pub(crate) fn finish_migrations(&self) -> Result<(), MigrateError> {
        self.migrate()
    }
}

/// Write a list or map of strings for a column that holds JSON.
pub fn to_json(value: &(impl Serialize + ?Sized)) -> String {
    serde_json::to_string(value).expect("a list or map of strings always serialises")
}

pub fn from_json<T: DeserializeOwned>(column: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e)))
}

// ---------------------------------------------------------------------------
// Schedule helpers
// ---------------------------------------------------------------------------

pub struct ScheduleRow {
    pub app: AppName,
    pub action: ActionName,
    pub cronexpr: String,
    pub last_fired_at: Option<String>,
}

// spec: SCHED#schedule-records
pub fn upsert_schedule_fired(
    db: &Db,
    app: &AppName,
    action: &ActionName,
    cronexpr: &str,
    fired_at: &str,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO action_schedules (app, action, cronexpr, last_fired_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (app, action, cronexpr)
         DO UPDATE SET last_fired_at = excluded.last_fired_at",
        rusqlite::params![app, action, cronexpr, fired_at],
    )?;
    Ok(())
}

pub fn list_schedules(db: &Db, app: &AppName) -> rusqlite::Result<Vec<ScheduleRow>> {
    let mut stmt = db.conn.prepare(
        "SELECT app, action, cronexpr, last_fired_at
         FROM action_schedules WHERE app = ?1",
    )?;
    let rows = stmt.query_map([app], |row| {
        Ok(ScheduleRow {
            app: row.get(0)?,
            action: row.get(1)?,
            cronexpr: row.get(2)?,
            last_fired_at: row.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn list_all_schedules(db: &Db) -> rusqlite::Result<Vec<ScheduleRow>> {
    let mut stmt = db
        .conn
        .prepare("SELECT app, action, cronexpr, last_fired_at FROM action_schedules")?;
    let rows = stmt.query_map([], |row| {
        Ok(ScheduleRow {
            app: row.get(0)?,
            action: row.get(1)?,
            cronexpr: row.get(2)?,
            last_fired_at: row.get(3)?,
        })
    })?;
    rows.collect()
}

// spec: SCHED#schedule-records
pub fn prune_schedules(
    db: &Db,
    app: &AppName,
    valid_pairs: &[(ActionName, String)],
) -> rusqlite::Result<()> {
    let current = list_schedules(db, app)?;
    for row in current {
        let key = (row.action.clone(), row.cronexpr.clone());
        if !valid_pairs.contains(&key) {
            db.conn.execute(
                "DELETE FROM action_schedules
                 WHERE app = ?1 AND action = ?2 AND cronexpr = ?3",
                rusqlite::params![app, row.action, row.cronexpr],
            )?;
        }
    }
    Ok(())
}

/// Ensure all declared schedules have rows (inserts missing ones without
/// overwriting existing `last_fired_at`).
pub fn ensure_schedules(
    db: &Db,
    app: &AppName,
    pairs: &[(ActionName, String)],
) -> rusqlite::Result<()> {
    for (action, cronexpr) in pairs {
        db.conn.execute(
            "INSERT OR IGNORE INTO action_schedules (app, action, cronexpr)
             VALUES (?1, ?2, ?3)",
            rusqlite::params![app, action, cronexpr],
        )?;
    }
    Ok(())
}

pub fn delete_schedules_for_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM action_schedules WHERE app = ?1",
        rusqlite::params![app],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// DbHandle — single-threaded DB actor
// ---------------------------------------------------------------------------

type DbJob = Box<dyn FnOnce(&Db) + Send + 'static>;

/// A cheaply-cloneable handle to a dedicated SQLite database thread.
///
/// All DB access is serialised through a single background `std::thread`.
/// Callers submit closures that receive `&Db` and block synchronously until
/// the closure returns. This eliminates the explicit mutex and the deadlock
/// risks that come with mixing db and other lock orderings.
#[derive(Clone)]
pub struct DbHandle {
    tx: std::sync::mpsc::SyncSender<DbJob>,
}

impl DbHandle {
    pub fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let db = Db::open(path)?;
        Ok(Self::from_db(db))
    }

    pub fn open_in_memory() -> Result<Self, MigrateError> {
        let db = Db::open_in_memory()?;
        Ok(Self::from_db(db))
    }

    pub fn from_db(db: Db) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<DbJob>(64);
        std::thread::Builder::new()
            .name("seedling-db".into())
            .spawn(move || {
                while let Ok(f) = rx.recv() {
                    f(&db);
                }
            })
            .expect("failed to spawn database thread");
        Self { tx }
    }

    /// Submit `f` to the database thread and block until it returns.
    pub fn call<R>(&self, f: impl FnOnce(&Db) -> R + Send + 'static) -> R
    where
        R: Send + 'static,
    {
        let (result_tx, result_rx) = std::sync::mpsc::sync_channel::<R>(0);
        let job: DbJob = Box::new(move |db| {
            let _ = result_tx.send(f(db));
        });
        self.tx.send(job).expect("database thread has exited");
        result_rx
            .recv()
            .expect("database thread exited without returning result")
    }
}

#[cfg(test)]
mod tests;
