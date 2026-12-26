use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, Result as SqlResult, types::Type};
use seedling_protocol::names::{ActionName, AppName};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

mod migrations {
    pub mod v14;
    pub mod v20;
    pub mod v58;
    pub mod v67;
}

struct Migration {
    version: i64,
    sql: &'static str,
    /// Override for migrations that need Rust logic alongside the SQL.
    /// If None, `execute_batch(sql)` is used.
    custom_run: Option<fn(&Connection) -> SqlResult<()>>,
}

// Canonical SQL for each migration version, used for tamper detection.
//
// NEVER modify these constants or the SQL files they point to after they have
// been deployed. Each is hashed when the migration first runs and the hash is
// stored in schema_version. A mismatch on startup means someone edited an
// existing migration — which is forbidden. Add a new version block instead.

// spec: IDN#instance-identity
// spec: HIST#observations
// spec: HIST#autonomous-operations
// spec: HIST#action-calls
// spec: OPS#initiating-events
// spec: SUSP#replay
const SQL_V2: &str = include_str!("db/migrations/v02.sql");
const SQL_V3: &str = include_str!("db/migrations/v03.sql");
// spec: APPS#persistence
const SQL_V4: &str = include_str!("db/migrations/v04.sql");
// spec: KEY#authorising-a-key
const SQL_V5: &str = include_str!("db/migrations/v05.sql");
// spec: PRM#parameter-storage
const SQL_V6: &str = include_str!("db/migrations/v06.sql");
const SQL_V7: &str = include_str!("db/migrations/v07.sql");
const SQL_V8: &str = include_str!("db/migrations/v08.sql");
// spec: FLTS#fault-records
const SQL_V9: &str = include_str!("db/migrations/v09.sql");
const SQL_V10: &str = include_str!("db/migrations/v10.sql");
const SQL_V11: &str = include_str!("db/migrations/v11.sql");
const SQL_V12: &str = include_str!("db/migrations/v12.sql");
const SQL_V13: &str = include_str!("db/migrations/v13.sql");
const SQL_V14: &str = migrations::v14::SQL;
const SQL_V15: &str = include_str!("db/migrations/v15.sql");
const SQL_V16: &str = include_str!("db/migrations/v16.sql");
const SQL_V17: &str = include_str!("db/migrations/v17.sql");
const SQL_V18: &str = include_str!("db/migrations/v18.sql");
const SQL_V19: &str = include_str!("db/migrations/v19.sql");
// spec: GEN#history-entries
// spec: GEN#bundle-storage
const SQL_V20: &str = migrations::v20::SQL;
// spec: OPS#initiating-events
const SQL_V21: &str = include_str!("db/migrations/v21.sql");
// spec: SCHED#schedule-records
const SQL_V22: &str = include_str!("db/migrations/v22.sql");
const SQL_V23: &str = include_str!("db/migrations/v23.sql");
const SQL_V24: &str = include_str!("db/migrations/v24.sql");
const SQL_V25: &str = include_str!("db/migrations/v25.sql");
const SQL_V26: &str = include_str!("db/migrations/v26.sql");
// spec: CTL#deployment-restart
const SQL_V27: &str = include_str!("db/migrations/v27.sql");
// spec: CTL#resource-stop
const SQL_V28: &str = include_str!("db/migrations/v28.sql");
// spec: SEC#storage
// spec: SEC#generation-history
const SQL_V29: &str = include_str!("db/migrations/v29.sql");
// spec: ACI#install, OPS#persistence
const SQL_V30: &str = include_str!("db/migrations/v30.sql");
const SQL_V31: &str = include_str!("db/migrations/v31.sql");
// spec: OPS#persistence
const SQL_V32: &str = include_str!("db/migrations/v32.sql");
// spec: TPL#persistence
const SQL_V33: &str = include_str!("db/migrations/v33.sql");
// spec: OPS#cancellation
const SQL_V34: &str = include_str!("db/migrations/v34.sql");
// spec: IMG#pins, IMG#image-usage-tracking
const SQL_V35: &str = include_str!("db/migrations/v35.sql");
// spec: IMG#image-usage-tracking
const SQL_V36: &str = include_str!("db/migrations/v36.sql");
// spec: IMG#pin-expiry
const SQL_V37: &str = include_str!("db/migrations/v37.sql");
// spec: SITE#site-services, SITE#external-mappings
const SQL_V38: &str = include_str!("db/migrations/v38.sql");
// spec: SITE#external-mappings
const SQL_V39: &str = include_str!("db/migrations/v39.sql");
// spec: SITE#site-services
const SQL_V40: &str = include_str!("db/migrations/v40.sql");
// spec: RT#signal-delivery
const SQL_V41: &str = include_str!("db/migrations/v41.sql");
// spec: TLS#dns-providers
// spec: TLS#certificate-signing-requests
// spec: TLS#certificate-selection
// spec: TLS#acme-dns-01-issuance
// spec: TLS#policies
const SQL_V42: &str = include_str!("db/migrations/v42.sql");
// spec: TLS#acme-accounts-and-settings
// spec: TLS#hostname-state
const SQL_V43: &str = include_str!("db/migrations/v43.sql");
// spec: TLS#acme-accounts-and-settings
const SQL_V44: &str = include_str!("db/migrations/v44.sql");
// spec: TLS#attempt-log
// spec: TLS#retry-blocks-and-retries
const SQL_V45: &str = include_str!("db/migrations/v45.sql");
// spec: TLS#retry-blocks-and-retries
const SQL_V46: &str = include_str!("db/migrations/v46.sql");
// spec: TLS#renewal
const SQL_V47: &str = include_str!("db/migrations/v47.sql");

const SQL_V48: &str = include_str!("db/migrations/v48.sql");
// spec: SITE#site-ingresses, SITE#attachments
const SQL_V49: &str = include_str!("db/migrations/v49.sql");
// spec: SITE#tailscale-discovery
const SQL_V50: &str = include_str!("db/migrations/v50.sql");
// spec: BSL#descriptions
const SQL_V51: &str = include_str!("db/migrations/v51.sql");
// spec: PRX#proxy-upgrades
const SQL_V52: &str = include_str!("db/migrations/v52.sql");
const SQL_V53: &str = include_str!("db/migrations/v53.sql");
// spec: AUTO#restart-record
// spec: AUTO#crash-loop-detection
const SQL_V54: &str = include_str!("db/migrations/v54.sql");
const SQL_V55: &str = include_str!("db/migrations/v55.sql");
const SQL_V56: &str = include_str!("db/migrations/v56.sql");
// spec: PRIO#priority-setting
const SQL_V57: &str = include_str!("db/migrations/v57.sql");
const SQL_V58: &str = migrations::v58::SQL;
const SQL_V59: &str = include_str!("db/migrations/v59.sql");
// spec: CNR#applications
const SQL_V60: &str = include_str!("db/migrations/v60.sql");
// spec: TCAN#applicability-and-availability
// spec: CHAIN#fall-through
const SQL_V61: &str = include_str!("db/migrations/v61.sql");
const SQL_V62: &str = include_str!("db/migrations/v62.sql");
const SQL_V63: &str = include_str!("db/migrations/v63.sql");
const SQL_V64: &str = include_str!("db/migrations/v64.sql");
const SQL_V65: &str = include_str!("db/migrations/v65.sql");
const SQL_V66: &str = include_str!("db/migrations/v66.sql");
const SQL_V67: &str = migrations::v67::SQL;
const SQL_V68: &str = include_str!("db/migrations/v68.sql");
const SQL_V69: &str = include_str!("db/migrations/v69.sql");
const SQL_V70: &str = include_str!("db/migrations/v70.sql");
const SQL_V71: &str = include_str!("db/migrations/v71.sql");
const SQL_V72: &str = include_str!("db/migrations/v72.sql");
const SQL_V73: &str = include_str!("db/migrations/v73.sql");
const SQL_V74: &str = include_str!("db/migrations/v74.sql");
const SQL_V75: &str = include_str!("db/migrations/v75.sql");
const SQL_V76: &str = include_str!("db/migrations/v76.sql");
// spec: TCAN#faults
const SQL_V77: &str = include_str!("db/migrations/v77.sql");
// spec: OPS#operation-scoped-volumes
const SQL_V78: &str = include_str!("db/migrations/v78.sql");
// spec: INFRA#service-addresses
const SQL_V79: &str = include_str!("db/migrations/v79.sql");
// spec: ACTU#deployment-and-job-instances
const SQL_V80: &str = include_str!("db/migrations/v80.sql");
// spec: OPS#shell-sessions
const SQL_V81: &str = include_str!("db/migrations/v81.sql");
// spec: GEN#history-entries
// spec: ACI#install
// spec: OPS#initiating-events
// spec: GRUN#gate-state
const SQL_V82: &str = include_str!("db/migrations/v82.sql");
const SQL_V83: &str = include_str!("db/migrations/v83.sql");
const SQL_V84: &str = include_str!("db/migrations/v84.sql");
// spec: LIM#breakers
const SQL_V85: &str = include_str!("db/migrations/v85.sql");
// spec: CNPY#registration-storage
const SQL_V86: &str = include_str!("db/migrations/v86.sql");
// spec: CNR#report-outcome
// spec: FLT#reporting-faults
const SQL_V87: &str = include_str!("db/migrations/v87.sql");
// spec: CDNS#settings
// spec: CDNS#records
const SQL_V88: &str = include_str!("db/migrations/v88.sql");
// spec: BKP#configuration-changes
// spec: BKP#outcome
const SQL_V89: &str = include_str!("db/migrations/v89.sql");
// spec: CNR#canopy-applications-of-an-app
// spec: CNR#application-health
const SQL_V90: &str = include_str!("db/migrations/v90.sql");
// spec: META#report-lifetime
const SQL_V91: &str = include_str!("db/migrations/v91.sql");
// spec: CNR#report-outcome
const SQL_V92: &str = include_str!("db/migrations/v92.sql");
const SQL_V93: &str = include_str!("db/migrations/v93.sql");
const SQL_V94: &str = include_str!("db/migrations/v94.sql");
// spec: ACTU#user-namespaces
const SQL_V95: &str = include_str!("db/migrations/v95.sql");
// spec: PGCL#clusters
const SQL_V96: &str = include_str!("db/migrations/v96.sql");
// spec: PGCL#fetching-the-catalog
const SQL_V97: &str = include_str!("db/migrations/v97.sql");
const SQL_V98: &str = include_str!("db/migrations/v98.sql");
const SQL_V99: &str = include_str!("db/migrations/v99.sql");
const SQL_V100: &str = include_str!("db/migrations/v100.sql");
const SQL_V101: &str = include_str!("db/migrations/v101.sql");
const SQL_V102: &str = include_str!("db/migrations/v102.sql");

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 2,
        sql: SQL_V2,
        custom_run: None,
    },
    Migration {
        version: 3,
        sql: SQL_V3,
        custom_run: None,
    },
    Migration {
        version: 4,
        sql: SQL_V4,
        custom_run: None,
    },
    Migration {
        version: 5,
        sql: SQL_V5,
        custom_run: None,
    },
    Migration {
        version: 6,
        sql: SQL_V6,
        custom_run: None,
    },
    Migration {
        version: 7,
        sql: SQL_V7,
        custom_run: None,
    },
    Migration {
        version: 8,
        sql: SQL_V8,
        custom_run: None,
    },
    Migration {
        version: 9,
        sql: SQL_V9,
        custom_run: None,
    },
    Migration {
        version: 10,
        sql: SQL_V10,
        custom_run: None,
    },
    Migration {
        version: 11,
        sql: SQL_V11,
        custom_run: None,
    },
    Migration {
        version: 12,
        sql: SQL_V12,
        custom_run: None,
    },
    Migration {
        version: 13,
        sql: SQL_V13,
        custom_run: None,
    },
    Migration {
        version: 14,
        sql: SQL_V14,
        custom_run: Some(migrations::v14::run),
    },
    Migration {
        version: 15,
        sql: SQL_V15,
        custom_run: None,
    },
    Migration {
        version: 16,
        sql: SQL_V16,
        custom_run: None,
    },
    Migration {
        version: 17,
        sql: SQL_V17,
        custom_run: None,
    },
    Migration {
        version: 18,
        sql: SQL_V18,
        custom_run: None,
    },
    Migration {
        version: 19,
        sql: SQL_V19,
        custom_run: None,
    },
    Migration {
        version: 20,
        sql: SQL_V20,
        custom_run: Some(migrations::v20::run),
    },
    Migration {
        version: 21,
        sql: SQL_V21,
        custom_run: None,
    },
    Migration {
        version: 22,
        sql: SQL_V22,
        custom_run: None,
    },
    Migration {
        version: 23,
        sql: SQL_V23,
        custom_run: None,
    },
    Migration {
        version: 24,
        sql: SQL_V24,
        custom_run: None,
    },
    Migration {
        version: 25,
        sql: SQL_V25,
        custom_run: None,
    },
    Migration {
        version: 26,
        sql: SQL_V26,
        custom_run: None,
    },
    Migration {
        version: 27,
        sql: SQL_V27,
        custom_run: None,
    },
    Migration {
        version: 28,
        sql: SQL_V28,
        custom_run: None,
    },
    Migration {
        version: 29,
        sql: SQL_V29,
        custom_run: None,
    },
    Migration {
        version: 30,
        sql: SQL_V30,
        custom_run: None,
    },
    Migration {
        version: 31,
        sql: SQL_V31,
        custom_run: None,
    },
    Migration {
        version: 32,
        sql: SQL_V32,
        custom_run: None,
    },
    Migration {
        version: 33,
        sql: SQL_V33,
        custom_run: None,
    },
    Migration {
        version: 34,
        sql: SQL_V34,
        custom_run: None,
    },
    Migration {
        version: 35,
        sql: SQL_V35,
        custom_run: None,
    },
    Migration {
        version: 36,
        sql: SQL_V36,
        custom_run: None,
    },
    Migration {
        version: 37,
        sql: SQL_V37,
        custom_run: None,
    },
    Migration {
        version: 38,
        sql: SQL_V38,
        custom_run: None,
    },
    Migration {
        version: 39,
        sql: SQL_V39,
        custom_run: None,
    },
    Migration {
        version: 40,
        sql: SQL_V40,
        custom_run: None,
    },
    Migration {
        version: 41,
        sql: SQL_V41,
        custom_run: None,
    },
    Migration {
        version: 42,
        sql: SQL_V42,
        custom_run: None,
    },
    Migration {
        version: 43,
        sql: SQL_V43,
        custom_run: None,
    },
    Migration {
        version: 44,
        sql: SQL_V44,
        custom_run: None,
    },
    Migration {
        version: 45,
        sql: SQL_V45,
        custom_run: None,
    },
    Migration {
        version: 46,
        sql: SQL_V46,
        custom_run: None,
    },
    Migration {
        version: 47,
        sql: SQL_V47,
        custom_run: None,
    },
    Migration {
        version: 48,
        sql: SQL_V48,
        custom_run: None,
    },
    Migration {
        version: 49,
        sql: SQL_V49,
        custom_run: None,
    },
    Migration {
        version: 50,
        sql: SQL_V50,
        custom_run: None,
    },
    Migration {
        version: 51,
        sql: SQL_V51,
        custom_run: None,
    },
    Migration {
        version: 52,
        sql: SQL_V52,
        custom_run: None,
    },
    Migration {
        version: 53,
        sql: SQL_V53,
        custom_run: None,
    },
    Migration {
        version: 54,
        sql: SQL_V54,
        custom_run: None,
    },
    Migration {
        version: 55,
        sql: SQL_V55,
        custom_run: None,
    },
    Migration {
        version: 56,
        sql: SQL_V56,
        custom_run: None,
    },
    Migration {
        version: 57,
        sql: SQL_V57,
        custom_run: None,
    },
    Migration {
        version: 58,
        sql: SQL_V58,
        custom_run: Some(migrations::v58::run),
    },
    Migration {
        version: 59,
        sql: SQL_V59,
        custom_run: None,
    },
    Migration {
        version: 60,
        sql: SQL_V60,
        custom_run: None,
    },
    Migration {
        version: 61,
        sql: SQL_V61,
        custom_run: None,
    },
    Migration {
        version: 62,
        sql: SQL_V62,
        custom_run: None,
    },
    Migration {
        version: 63,
        sql: SQL_V63,
        custom_run: None,
    },
    Migration {
        version: 64,
        sql: SQL_V64,
        custom_run: None,
    },
    Migration {
        version: 65,
        sql: SQL_V65,
        custom_run: None,
    },
    Migration {
        version: 66,
        sql: SQL_V66,
        custom_run: None,
    },
    Migration {
        version: 67,
        sql: SQL_V67,
        custom_run: Some(migrations::v67::run),
    },
    Migration {
        version: 68,
        sql: SQL_V68,
        custom_run: None,
    },
    Migration {
        version: 69,
        sql: SQL_V69,
        custom_run: None,
    },
    Migration {
        version: 70,
        sql: SQL_V70,
        custom_run: None,
    },
    Migration {
        version: 71,
        sql: SQL_V71,
        custom_run: None,
    },
    Migration {
        version: 72,
        sql: SQL_V72,
        custom_run: None,
    },
    Migration {
        version: 73,
        sql: SQL_V73,
        custom_run: None,
    },
    Migration {
        version: 74,
        sql: SQL_V74,
        custom_run: None,
    },
    Migration {
        version: 75,
        sql: SQL_V75,
        custom_run: None,
    },
    Migration {
        version: 76,
        sql: SQL_V76,
        custom_run: None,
    },
    Migration {
        version: 77,
        sql: SQL_V77,
        custom_run: None,
    },
    Migration {
        version: 78,
        sql: SQL_V78,
        custom_run: None,
    },
    Migration {
        version: 79,
        sql: SQL_V79,
        custom_run: None,
    },
    Migration {
        version: 80,
        sql: SQL_V80,
        custom_run: None,
    },
    Migration {
        version: 81,
        sql: SQL_V81,
        custom_run: None,
    },
    Migration {
        version: 82,
        sql: SQL_V82,
        custom_run: None,
    },
    Migration {
        version: 83,
        sql: SQL_V83,
        custom_run: None,
    },
    Migration {
        version: 84,
        sql: SQL_V84,
        custom_run: None,
    },
    Migration {
        version: 85,
        sql: SQL_V85,
        custom_run: None,
    },
    Migration {
        version: 86,
        sql: SQL_V86,
        custom_run: None,
    },
    Migration {
        version: 87,
        sql: SQL_V87,
        custom_run: None,
    },
    Migration {
        version: 88,
        sql: SQL_V88,
        custom_run: None,
    },
    Migration {
        version: 89,
        sql: SQL_V89,
        custom_run: None,
    },
    Migration {
        version: 90,
        sql: SQL_V90,
        custom_run: None,
    },
    Migration {
        version: 91,
        sql: SQL_V91,
        custom_run: None,
    },
    Migration {
        version: 92,
        sql: SQL_V92,
        custom_run: None,
    },
    Migration {
        version: 93,
        sql: SQL_V93,
        custom_run: None,
    },
    // spec: PRM#parameter-storage
    Migration {
        version: 94,
        sql: SQL_V94,
        custom_run: None,
    },
    Migration {
        version: 95,
        sql: SQL_V95,
        custom_run: None,
    },
    Migration {
        version: 96,
        sql: SQL_V96,
        custom_run: None,
    },
    Migration {
        version: 97,
        sql: SQL_V97,
        custom_run: None,
    },
    // spec: PGDA#allocation
    Migration {
        version: 98,
        sql: SQL_V98,
        custom_run: None,
    },
    // spec: PGCL#resource-parts
    // spec: PGCL#overrides
    Migration {
        version: 99,
        sql: SQL_V99,
        custom_run: None,
    },
    // spec: PGDA#declarations
    // spec: PGDA#mappings
    Migration {
        version: 100,
        sql: SQL_V100,
        custom_run: None,
    },
    // spec: HIST#published-events
    Migration {
        version: 101,
        sql: SQL_V101,
        custom_run: None,
    },
    // spec: MPRC#unreadable-state
    // spec: MPRC#reports
    // spec: BKP#configuration-contents
    Migration {
        version: 102,
        sql: SQL_V102,
        custom_run: None,
    },
];

fn migration_hash(sql: &str) -> String {
    let digest = Sha256::digest(sql.as_bytes());
    let mut s = String::with_capacity(digest.len() * 2);
    use std::fmt::Write as _;
    for b in digest.as_slice() {
        write!(s, "{b:02x}").expect("write to String is infallible");
    }
    s
}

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

    pub fn open_in_memory() -> SqlResult<Self> {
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

    // NEVER edit or delete an existing migration block, and NEVER modify an
    // existing SQL file under db/migrations/. Once a migration has shipped the
    // schema_version row for it exists in production databases, and the stored
    // hash will no longer match the edited content — causing a panic on startup.
    // Always add a new Migration entry and a new SQL/RS file instead.
    fn migrate(&self) -> SqlResult<()> {
        self.apply_migrations(None)?;
        self.verify_migrations()?;
        Ok(())
    }

    /// A database migrated only as far as `last`, to exercise a later
    /// migration against data written under the schema before it.
    #[cfg(test)]
    pub(crate) fn open_in_memory_through(last: i64) -> SqlResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let db = Self { conn };
        db.apply_migrations(Some(last))?;
        Ok(db)
    }

    #[cfg(test)]
    pub(crate) fn finish_migrations(&self) -> SqlResult<()> {
        self.migrate()
    }

    fn apply_migrations(&self, last: Option<i64>) -> SqlResult<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version (
                version     INTEGER NOT NULL,
                migrated_at TEXT,
                hash        TEXT
            );",
        )?;

        // Upgrade existing schema_version tables that predate hash tracking.
        // SQLite errors if a column already exists; we silently ignore those.
        let _ = self
            .conn
            .execute_batch("ALTER TABLE schema_version ADD COLUMN migrated_at TEXT;");
        let _ = self
            .conn
            .execute_batch("ALTER TABLE schema_version ADD COLUMN hash TEXT;");

        let version: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let tx = self.conn.unchecked_transaction()?;

        for m in MIGRATIONS {
            if last.is_some_and(|l| m.version > l) {
                break;
            }
            if version < m.version {
                match m.custom_run {
                    Some(f) => f(&self.conn)?,
                    None => self.conn.execute_batch(m.sql)?,
                }
                self.record_migration(m.version, m.sql)?;
            }
        }

        tx.commit()?;

        Ok(())
    }

    fn record_migration(&self, version: i64, sql: &str) -> SqlResult<()> {
        let hash = migration_hash(sql);
        let now = jiff::Timestamp::now().to_string();
        self.conn.execute(
            "INSERT INTO schema_version (version, migrated_at, hash) VALUES (?1, ?2, ?3)",
            rusqlite::params![version, now, hash],
        )?;
        Ok(())
    }

    fn verify_migrations(&self) -> SqlResult<()> {
        for m in MIGRATIONS {
            let expected = migration_hash(m.sql);
            match self.conn.query_row(
                "SELECT hash FROM schema_version WHERE version = ?1",
                [m.version],
                |r| r.get::<_, Option<String>>(0),
            ) {
                Ok(Some(stored)) => {
                    if stored != expected {
                        panic!(
                            "Migration {} has been tampered with!\n\
                             Stored hash:   {stored}\n\
                             Expected hash: {expected}\n\
                             Never edit existing migration files — \
                             add a new version block instead.",
                            m.version
                        );
                    }
                }
                Ok(None) => {
                    // Applied before hash tracking was introduced; seal it now.
                    self.conn.execute(
                        "UPDATE schema_version \
                         SET hash = ?1, migrated_at = COALESCE(migrated_at, '(pre-hash-tracking)') \
                         WHERE version = ?2",
                        rusqlite::params![expected, m.version],
                    )?;
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    // Not yet applied — nothing to verify.
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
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

    pub fn open_in_memory() -> rusqlite::Result<Self> {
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
