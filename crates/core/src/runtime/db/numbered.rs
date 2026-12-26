//! The runner for the numbered migrations, which came before named ones.
//!
//! It is here for one release, to finish any database an earlier release left
//! part way through them. [`migrate`](super::migrate) then converts the
//! database, and nothing is added here.

use rusqlite::{Connection, Result as SqlResult};
use sha2::{Digest, Sha256};

use super::migrate::MigrateError;

mod v14;
mod v20;
mod v58;
mod v67;

struct Migration {
    version: i64,
    sql: &'static str,
    /// Override for migrations that need Rust logic alongside the SQL.
    /// If None, `execute_batch(sql)` is used.
    custom_run: Option<fn(&Connection) -> SqlResult<()>>,
}

// Each is hashed when it runs, and `verify_hashes` holds a database to the hash,
// so these and the files they point to never change.

// spec: IDN#instance-identity
// spec: HIST#observations
// spec: HIST#autonomous-operations
// spec: HIST#action-calls
// spec: OPS#initiating-events
// spec: SUSP#replay
const SQL_V2: &str = include_str!("numbered/v02.sql");
const SQL_V3: &str = include_str!("numbered/v03.sql");
// spec: APPS#persistence
const SQL_V4: &str = include_str!("numbered/v04.sql");
// spec: KEY#authorising-a-key
const SQL_V5: &str = include_str!("numbered/v05.sql");
// spec: PRM#parameter-storage
const SQL_V6: &str = include_str!("numbered/v06.sql");
const SQL_V7: &str = include_str!("numbered/v07.sql");
const SQL_V8: &str = include_str!("numbered/v08.sql");
// spec: FLTS#fault-records
const SQL_V9: &str = include_str!("numbered/v09.sql");
const SQL_V10: &str = include_str!("numbered/v10.sql");
const SQL_V11: &str = include_str!("numbered/v11.sql");
const SQL_V12: &str = include_str!("numbered/v12.sql");
const SQL_V13: &str = include_str!("numbered/v13.sql");
const SQL_V14: &str = v14::SQL;
const SQL_V15: &str = include_str!("numbered/v15.sql");
const SQL_V16: &str = include_str!("numbered/v16.sql");
const SQL_V17: &str = include_str!("numbered/v17.sql");
const SQL_V18: &str = include_str!("numbered/v18.sql");
const SQL_V19: &str = include_str!("numbered/v19.sql");
// spec: GEN#history-entries
// spec: GEN#bundle-storage
const SQL_V20: &str = v20::SQL;
// spec: OPS#initiating-events
const SQL_V21: &str = include_str!("numbered/v21.sql");
// spec: SCHED#schedule-records
const SQL_V22: &str = include_str!("numbered/v22.sql");
const SQL_V23: &str = include_str!("numbered/v23.sql");
const SQL_V24: &str = include_str!("numbered/v24.sql");
const SQL_V25: &str = include_str!("numbered/v25.sql");
const SQL_V26: &str = include_str!("numbered/v26.sql");
// spec: CTL#deployment-restart
const SQL_V27: &str = include_str!("numbered/v27.sql");
// spec: CTL#resource-stop
const SQL_V28: &str = include_str!("numbered/v28.sql");
// spec: SEC#storage
// spec: SEC#generation-history
const SQL_V29: &str = include_str!("numbered/v29.sql");
// spec: ACI#install, OPS#persistence
const SQL_V30: &str = include_str!("numbered/v30.sql");
const SQL_V31: &str = include_str!("numbered/v31.sql");
// spec: OPS#persistence
const SQL_V32: &str = include_str!("numbered/v32.sql");
// spec: TPL#persistence
const SQL_V33: &str = include_str!("numbered/v33.sql");
// spec: OPS#cancellation
const SQL_V34: &str = include_str!("numbered/v34.sql");
// spec: IMG#pins, IMG#image-usage-tracking
const SQL_V35: &str = include_str!("numbered/v35.sql");
// spec: IMG#image-usage-tracking
const SQL_V36: &str = include_str!("numbered/v36.sql");
// spec: IMG#pin-expiry
const SQL_V37: &str = include_str!("numbered/v37.sql");
// spec: SITE#site-services, SITE#external-mappings
const SQL_V38: &str = include_str!("numbered/v38.sql");
// spec: SITE#external-mappings
const SQL_V39: &str = include_str!("numbered/v39.sql");
// spec: SITE#site-services
const SQL_V40: &str = include_str!("numbered/v40.sql");
// spec: RT#signal-delivery
const SQL_V41: &str = include_str!("numbered/v41.sql");
// spec: TLS#dns-providers
// spec: TLS#certificate-signing-requests
// spec: TLS#certificate-selection
// spec: TLS#acme-dns-01-issuance
// spec: TLS#policies
const SQL_V42: &str = include_str!("numbered/v42.sql");
// spec: TLS#acme-accounts-and-settings
// spec: TLS#hostname-state
const SQL_V43: &str = include_str!("numbered/v43.sql");
// spec: TLS#acme-accounts-and-settings
const SQL_V44: &str = include_str!("numbered/v44.sql");
// spec: TLS#attempt-log
// spec: TLS#retry-blocks-and-retries
const SQL_V45: &str = include_str!("numbered/v45.sql");
// spec: TLS#retry-blocks-and-retries
const SQL_V46: &str = include_str!("numbered/v46.sql");
// spec: TLS#renewal
const SQL_V47: &str = include_str!("numbered/v47.sql");

const SQL_V48: &str = include_str!("numbered/v48.sql");
// spec: SITE#site-ingresses, SITE#attachments
const SQL_V49: &str = include_str!("numbered/v49.sql");
// spec: SITE#tailscale-discovery
const SQL_V50: &str = include_str!("numbered/v50.sql");
// spec: BSL#descriptions
const SQL_V51: &str = include_str!("numbered/v51.sql");
// spec: PRX#proxy-upgrades
const SQL_V52: &str = include_str!("numbered/v52.sql");
const SQL_V53: &str = include_str!("numbered/v53.sql");
// spec: AUTO#restart-record
// spec: AUTO#crash-loop-detection
const SQL_V54: &str = include_str!("numbered/v54.sql");
const SQL_V55: &str = include_str!("numbered/v55.sql");
const SQL_V56: &str = include_str!("numbered/v56.sql");
// spec: PRIO#priority-setting
const SQL_V57: &str = include_str!("numbered/v57.sql");
const SQL_V58: &str = v58::SQL;
const SQL_V59: &str = include_str!("numbered/v59.sql");
// spec: CNR#applications
const SQL_V60: &str = include_str!("numbered/v60.sql");
// spec: TCAN#applicability-and-availability
// spec: CHAIN#fall-through
const SQL_V61: &str = include_str!("numbered/v61.sql");
const SQL_V62: &str = include_str!("numbered/v62.sql");
const SQL_V63: &str = include_str!("numbered/v63.sql");
const SQL_V64: &str = include_str!("numbered/v64.sql");
const SQL_V65: &str = include_str!("numbered/v65.sql");
const SQL_V66: &str = include_str!("numbered/v66.sql");
const SQL_V67: &str = v67::SQL;
const SQL_V68: &str = include_str!("numbered/v68.sql");
const SQL_V69: &str = include_str!("numbered/v69.sql");
const SQL_V70: &str = include_str!("numbered/v70.sql");
const SQL_V71: &str = include_str!("numbered/v71.sql");
const SQL_V72: &str = include_str!("numbered/v72.sql");
const SQL_V73: &str = include_str!("numbered/v73.sql");
const SQL_V74: &str = include_str!("numbered/v74.sql");
const SQL_V75: &str = include_str!("numbered/v75.sql");
const SQL_V76: &str = include_str!("numbered/v76.sql");
// spec: TCAN#faults
const SQL_V77: &str = include_str!("numbered/v77.sql");
// spec: OPS#operation-scoped-volumes
const SQL_V78: &str = include_str!("numbered/v78.sql");
// spec: INFRA#service-addresses
const SQL_V79: &str = include_str!("numbered/v79.sql");
// spec: ACTU#deployment-and-job-instances
const SQL_V80: &str = include_str!("numbered/v80.sql");
// spec: OPS#shell-sessions
const SQL_V81: &str = include_str!("numbered/v81.sql");
// spec: GEN#history-entries
// spec: ACI#install
// spec: OPS#initiating-events
// spec: GRUN#gate-state
const SQL_V82: &str = include_str!("numbered/v82.sql");
const SQL_V83: &str = include_str!("numbered/v83.sql");
const SQL_V84: &str = include_str!("numbered/v84.sql");
// spec: LIM#breakers
const SQL_V85: &str = include_str!("numbered/v85.sql");
// spec: CNPY#registration-storage
const SQL_V86: &str = include_str!("numbered/v86.sql");
// spec: CNR#report-outcome
// spec: FLT#reporting-faults
const SQL_V87: &str = include_str!("numbered/v87.sql");
// spec: CDNS#settings
// spec: CDNS#records
const SQL_V88: &str = include_str!("numbered/v88.sql");
// spec: BKP#configuration-changes
// spec: BKP#outcome
const SQL_V89: &str = include_str!("numbered/v89.sql");
// spec: CNR#canopy-applications-of-an-app
// spec: CNR#application-health
const SQL_V90: &str = include_str!("numbered/v90.sql");
// spec: META#report-lifetime
const SQL_V91: &str = include_str!("numbered/v91.sql");
// spec: CNR#report-outcome
const SQL_V92: &str = include_str!("numbered/v92.sql");
const SQL_V93: &str = include_str!("numbered/v93.sql");
const SQL_V94: &str = include_str!("numbered/v94.sql");
// spec: ACTU#user-namespaces
const SQL_V95: &str = include_str!("numbered/v95.sql");
// spec: PGCL#clusters
const SQL_V96: &str = include_str!("numbered/v96.sql");
// spec: PGCL#fetching-the-catalog
const SQL_V97: &str = include_str!("numbered/v97.sql");
const SQL_V98: &str = include_str!("numbered/v98.sql");
const SQL_V99: &str = include_str!("numbered/v99.sql");
const SQL_V100: &str = include_str!("numbered/v100.sql");
const SQL_V101: &str = include_str!("numbered/v101.sql");
// spec: PGDA#held-databases
const SQL_V102: &str = include_str!("numbered/v102.sql");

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
        custom_run: Some(v14::run),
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
        custom_run: Some(v20::run),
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
        custom_run: Some(v58::run),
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
        custom_run: Some(v67::run),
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
    // spec: PGDA#held-databases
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

/// Bring the database through the numbered migrations, as far as `last`.
///
/// The caller holds the transaction all of it happens in.
pub(super) fn apply(conn: &Connection, last: Option<i64>) -> Result<(), MigrateError> {
    prepare(conn)?;
    let version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?;
    for m in MIGRATIONS {
        if last.is_some_and(|l| m.version > l) {
            break;
        }
        if version < m.version {
            match m.custom_run {
                Some(f) => f(conn),
                None => conn.execute_batch(m.sql),
            }
            .and_then(|()| record(conn, m))
            .map_err(|source| MigrateError::Failed {
                name: format!("v{:02}", m.version),
                source,
            })?;
        }
    }
    Ok(())
}

/// Require the database to have received exactly the numbered migrations.
///
/// [`apply`] ignores a version above the ones it knows, so a database that ran
/// an unmerged branch's migration looks up to date to it.
pub(super) fn verify(conn: &Connection) -> Result<(), MigrateError> {
    verify_hashes(conn)?;
    let received: Vec<i64> = conn
        .prepare("SELECT version FROM schema_version ORDER BY version")?
        .query_map([], |r| r.get(0))?
        .collect::<SqlResult<_>>()?;
    let expected: Vec<i64> = MIGRATIONS.iter().map(|m| m.version).collect();
    if received == expected {
        return Ok(());
    }
    let extra = received
        .iter()
        .enumerate()
        .filter(|(i, v)| !expected.contains(v) || received[..*i].contains(v))
        .map(|(_, v)| *v)
        .collect();
    let missing = expected
        .iter()
        .filter(|v| !received.contains(v))
        .copied()
        .collect();
    Err(MigrateError::Numbered { extra, missing })
}

fn prepare(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
            version     INTEGER NOT NULL,
            migrated_at TEXT,
            hash        TEXT
        );",
    )?;

    // Upgrade existing schema_version tables that predate hash tracking.
    // SQLite errors if a column already exists; we silently ignore those.
    let _ = conn.execute_batch("ALTER TABLE schema_version ADD COLUMN migrated_at TEXT;");
    let _ = conn.execute_batch("ALTER TABLE schema_version ADD COLUMN hash TEXT;");
    Ok(())
}

fn record(conn: &Connection, m: &Migration) -> SqlResult<()> {
    conn.execute(
        "INSERT INTO schema_version (version, migrated_at, hash) VALUES (?1, ?2, ?3)",
        rusqlite::params![
            m.version,
            jiff::Timestamp::now().to_string(),
            migration_hash(m.sql)
        ],
    )?;
    Ok(())
}

/// Two branches could each add a migration under one number, and the hash is
/// what tells a database that ran the other one.
fn verify_hashes(conn: &Connection) -> SqlResult<()> {
    for m in MIGRATIONS {
        let expected = migration_hash(m.sql);
        match conn.query_row(
            "SELECT hash FROM schema_version WHERE version = ?1",
            [m.version],
            |r| r.get::<_, Option<String>>(0),
        ) {
            Ok(Some(stored)) => {
                if stored != expected {
                    panic!(
                        "Migration {} has been tampered with!\n\
                         Stored hash:   {stored}\n\
                         Expected hash: {expected}",
                        m.version
                    );
                }
            }
            // Applied before hash tracking was introduced, or not at all.
            Ok(None) | Err(rusqlite::Error::QueryReturnedNoRows) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
