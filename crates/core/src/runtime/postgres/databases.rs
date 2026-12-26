//! The names and passwords the runtime has recorded for apps' Postgres
//! databases.
//!
//! A record outlives the declaration that caused it: an app's definition can
//! stop declaring a database or a role without the names it holds on a cluster
//! moving, so what a workload connects with is decided by the record, never by
//! what the definition now says.

use std::collections::{BTreeMap, BTreeSet};

use secrecy::{ExposeSecret as _, SecretString};
use seedling_protocol::names::AppName;

use crate::runtime::db::Db;
use crate::runtime::postgres::declarations::{self, Declarations};
use crate::runtime::postgres::held;
use crate::runtime::postgres::names::{Allocation, Key, Names};
use crate::runtime::secrets::Cipher;

/// The owner role's `role` column, which no declaration names.
const OWNER: &str = "";

/// Why a proposal could not be recorded.
#[derive(Debug)]
pub enum RecordError {
    /// A name the evaluation proposed was taken between its proposal and this
    /// commit.
    // spec: PGDA#allocation
    NameTaken { name: String },
    /// The database or the cipher failed.
    Failed(rusqlite::Error),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NameTaken { name } => {
                write!(f, "the Postgres name '{name}' was taken meanwhile")
            }
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<rusqlite::Error> for RecordError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(e)
    }
}

/// The `role` column for a key's role.
fn role_column(key: &Key) -> &str {
    key.role.as_deref().unwrap_or(OWNER)
}

/// Every allocation recorded for `app`.
// spec: PGDA#allocation
pub fn recorded(
    db: &Db,
    cipher: &Cipher,
    app: &AppName,
) -> rusqlite::Result<BTreeMap<Key, Allocation>> {
    let mut stmt = db.conn.prepare(
        "SELECT database, role, dbname, role_name, password_ciphertext \
         FROM postgres_database_names WHERE app = ?1",
    )?;
    let rows = stmt.query_map([app], |row| {
        let database: String = row.get(0)?;
        let role: String = row.get(1)?;
        let dbname: String = row.get(2)?;
        let role_name: String = row.get(3)?;
        let ciphertext: Vec<u8> = row.get(4)?;
        Ok((database, role, dbname, role_name, ciphertext))
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (database, role, dbname, role_name, ciphertext) = row?;
        let password = cipher.decrypt(&ciphertext).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, Box::new(e))
        })?;
        let key = Key {
            database,
            role: (role != OWNER).then_some(role),
        };
        out.insert(
            key,
            Allocation {
                dbname,
                role_name,
                password: password.expose_secret().to_owned(),
            },
        );
    }
    Ok(out)
}

/// Every database name recorded on the host, held databases' included.
// spec: PGDA#allocation
pub fn taken_databases(db: &Db) -> rusqlite::Result<BTreeSet<String>> {
    let mut stmt = db.conn.prepare(
        "SELECT dbname FROM postgres_database_names \
         UNION SELECT dbname FROM postgres_held_databases",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// Every role name recorded on the host, held databases' roles' included.
// spec: PGDA#allocation
pub fn taken_roles(db: &Db) -> rusqlite::Result<BTreeSet<String>> {
    let mut stmt = db.conn.prepare(
        "SELECT role_name FROM postgres_database_names \
         UNION SELECT role_name FROM postgres_held_database_roles",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// The allocation for evaluating `app`'s definition on this host: what is
/// recorded for it, over every name recorded for any app.
// spec: PGDA#allocation
pub fn names(db: &Db, cipher: &Cipher, app: &AppName) -> rusqlite::Result<Names> {
    Ok(Names::new(
        app.as_str(),
        recorded(db, cipher, app)?,
        taken_databases(db)?,
        taken_roles(db)?,
    ))
}

/// Record `proposals` for `app`.
///
/// The caller holds the transaction that commits the generation or other
/// change this evaluation belongs to, so the check that each proposed name is
/// free and the taking of it are one step: the unique indexes refuse a name
/// another writer took since it was proposed, a name a held database took is
/// looked for here, and the whole commit is rolled back rather than leaving
/// half the names taken.
// spec: PGDA#allocation
pub fn record(
    db: &Db,
    cipher: &Cipher,
    app: &AppName,
    proposals: &BTreeMap<Key, Allocation>,
) -> Result<(), RecordError> {
    for (key, allocation) in proposals {
        // spec: PGDA#allocation
        if let Some(name) = held::name_held(db, &allocation.dbname, &allocation.role_name)? {
            return Err(RecordError::NameTaken { name });
        }
        let ciphertext = cipher
            .encrypt(&SecretString::new(allocation.password.clone().into()))
            .map_err(|e| {
                RecordError::Failed(rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
            })?;
        let result = db.conn.execute(
            "INSERT INTO postgres_database_names \
             (app, database, role, dbname, role_name, password_ciphertext) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                app,
                key.database,
                role_column(key),
                allocation.dbname,
                allocation.role_name,
                ciphertext,
            ],
        );
        match result {
            Ok(_) => {}
            // spec: PGDA#allocation
            // The unique indexes are what makes the check and the take one
            // step, so a violation is a name taken meanwhile rather than a
            // fault of this host's database.
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Err(RecordError::NameTaken {
                    name: taken_name(db, key, allocation)?,
                });
            }
            Err(e) => return Err(RecordError::Failed(e)),
        }
    }
    Ok(())
}

/// Record `proposals` for `app` in a commit of their own, all of them or
/// none, for an evaluation whose adoption records no generation.
// spec: PGDA#allocation
pub fn record_all(
    db: &Db,
    cipher: &Cipher,
    app: &AppName,
    proposals: &BTreeMap<Key, Allocation>,
) -> Result<(), RecordError> {
    let tx = db.conn.unchecked_transaction()?;
    record(db, cipher, app, proposals)?;
    tx.commit()?;
    Ok(())
}

/// Which of `allocation`'s names another record holds, for a recording the
/// unique indexes refused.
///
/// Only the owner role's row holds the database's name, so the database name
/// is the one taken only where an owner role was refused and another
/// database's owner role holds it.
fn taken_name(db: &Db, key: &Key, allocation: &Allocation) -> rusqlite::Result<String> {
    let database_taken = key.role.is_none()
        && db.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM postgres_database_names \
             WHERE role = ?1 AND dbname = ?2)",
            rusqlite::params![OWNER, allocation.dbname],
            |row| row.get::<_, bool>(0),
        )?;
    Ok(if database_taken {
        allocation.dbname.clone()
    } else {
        allocation.role_name.clone()
    })
}

/// What an evaluation leaves to record of an app's Postgres databases: the
/// names and passwords it proposed, and what it declares.
///
/// Both are recorded by the one commit that adopts the evaluation.
// spec: PGDA#allocation
// spec: PGDA#declarations
#[derive(Debug, Clone, Default)]
pub struct Recording {
    pub proposals: BTreeMap<Key, Allocation>,
    /// What the evaluation declares, where it succeeded. An evaluation that
    /// failed says nothing of which databases the app declares, so it leaves
    /// the recorded declarations as they are.
    pub declarations: Option<Declarations>,
}

impl Recording {
    /// What `app`'s evaluation leaves to record, `succeeded` saying whether the
    /// evaluation ran to the end.
    pub fn of(app: &crate::defs::app::App, succeeded: bool) -> Self {
        Self {
            proposals: app
                .postgres
                .as_ref()
                .map(|held| held.proposals().clone())
                .unwrap_or_default(),
            declarations: succeeded.then(|| declarations::declared_by(&app.def.load())),
        }
    }

    /// Whether recording this changes anything, given what is recorded of the
    /// app's declarations.
    pub fn is_needed(&self, recorded: &Declarations) -> bool {
        !self.proposals.is_empty()
            || self
                .declarations
                .as_ref()
                .is_some_and(|declared| !same_declarations(declared, recorded))
    }

    /// Record it for `app`, in the caller's transaction.
    pub fn record(&self, db: &Db, cipher: &Cipher, app: &AppName) -> Result<(), RecordError> {
        record(db, cipher, app, &self.proposals)?;
        if let Some(declared) = &self.declarations {
            declarations::record(db, app, declared)?;
        }
        Ok(())
    }

    /// Record it for `app` in a commit of its own, all of it or none.
    pub fn record_all(&self, db: &Db, cipher: &Cipher, app: &AppName) -> Result<(), RecordError> {
        let tx = db.conn.unchecked_transaction()?;
        self.record(db, cipher, app)?;
        tx.commit()?;
        Ok(())
    }
}

/// Whether recording `declared` over `recorded` would leave the databases it
/// declares as they are, and none of the others declared.
fn same_declarations(declared: &Declarations, recorded: &Declarations) -> bool {
    let declared_now: Declarations = recorded
        .iter()
        .filter(|(_, d)| d.declared)
        .map(|(k, d)| (k.clone(), d.clone()))
        .collect();
    *declared == declared_now
}

/// Discard the allocations of `keys` recorded for `app`, in the caller's
/// transaction.
pub fn forget<'a>(
    db: &Db,
    app: &AppName,
    keys: impl IntoIterator<Item = &'a Key>,
) -> rusqlite::Result<()> {
    for key in keys {
        db.conn.execute(
            "DELETE FROM postgres_database_names WHERE app = ?1 AND database = ?2 AND role = ?3",
            rusqlite::params![app, key.database, role_column(key)],
        )?;
    }
    Ok(())
}

/// Discard every allocation recorded for `app`.
// spec: PGDA#allocation
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.conn
        .execute("DELETE FROM postgres_database_names WHERE app = ?1", [app])?;
    declarations::delete_app(db, app)?;
    Ok(())
}

/// The recorded passwords of every role of `app`'s Postgres databases.
///
/// Recorded whether or not the definition still declares the database or the
/// role, because a value that was handed to a workload stays sensitive after
/// the declaration goes.
// spec: SEC#matching
pub fn passwords(db: &Db, cipher: &Cipher, app: &AppName) -> rusqlite::Result<Vec<String>> {
    Ok(recorded(db, cipher, app)?
        .into_values()
        .map(|allocation| allocation.password)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open_in_memory().expect("the database opens")
    }

    fn app() -> AppName {
        AppName::new("shop").expect("a valid app name")
    }

    fn allocation(dbname: &str, role_name: &str) -> Allocation {
        Allocation {
            dbname: dbname.to_owned(),
            role_name: role_name.to_owned(),
            password: "a-password".to_owned(),
        }
    }

    // spec: PGDA#allocation
    #[test]
    fn a_recorded_allocation_reads_back_with_its_password() {
        let db = db();
        let cipher = Cipher::for_tests();
        let proposals = BTreeMap::from([
            (
                Key::database("orders"),
                allocation("shop_orders", "shop_orders"),
            ),
            (
                Key::role("orders", "reporting"),
                allocation("shop_orders", "shop_orders_reporting"),
            ),
        ]);
        record(&db, &cipher, &app(), &proposals).expect("the proposals record");
        assert_eq!(recorded(&db, &cipher, &app()).unwrap(), proposals);
    }

    // spec: PGDA#allocation
    #[test]
    fn a_database_name_another_database_holds_is_refused() {
        let db = db();
        let cipher = Cipher::for_tests();
        record(
            &db,
            &cipher,
            &app(),
            &BTreeMap::from([(
                Key::database("orders"),
                allocation("shop_orders", "shop_orders"),
            )]),
        )
        .expect("the first records");
        let other = AppName::new("other").unwrap();
        let err = record(
            &db,
            &cipher,
            &other,
            &BTreeMap::from([(
                Key::database("orders"),
                allocation("shop_orders", "other_orders"),
            )]),
        )
        .expect_err("the same database name is refused");
        assert!(
            matches!(&err, RecordError::NameTaken { name } if name == "shop_orders"),
            "got {err:?}"
        );
    }

    // spec: PGDA#allocation
    #[test]
    fn a_role_name_another_role_holds_is_refused() {
        let db = db();
        let cipher = Cipher::for_tests();
        record(
            &db,
            &cipher,
            &app(),
            &BTreeMap::from([(
                Key::database("orders"),
                allocation("shop_orders", "shop_orders"),
            )]),
        )
        .expect("the first records");
        let err = record(
            &db,
            &cipher,
            &app(),
            &BTreeMap::from([(
                Key::database("other"),
                allocation("shop_other", "shop_orders"),
            )]),
        )
        .expect_err("the same role name is refused");
        assert!(
            matches!(&err, RecordError::NameTaken { name } if name == "shop_orders"),
            "got {err:?}"
        );
    }

    // spec: PGDA#allocation
    #[test]
    fn every_role_of_one_database_may_carry_its_database_name() {
        let db = db();
        let cipher = Cipher::for_tests();
        let names = Names::new(
            "shop",
            BTreeMap::new(),
            taken_databases(&db).unwrap(),
            taken_roles(&db).unwrap(),
        );
        for key in [
            Key::database("orders"),
            Key::role("orders", "reporting"),
            Key::role("orders", "etl"),
        ] {
            names.get(&key).expect("a name is free");
        }
        record(&db, &cipher, &app(), &names.proposals()).expect("one database's roles record");
    }

    // spec: PGDA#allocation
    #[test]
    fn deregistration_discards_an_apps_records() {
        let db = db();
        let cipher = Cipher::for_tests();
        record(
            &db,
            &cipher,
            &app(),
            &BTreeMap::from([(
                Key::database("orders"),
                allocation("shop_orders", "shop_orders"),
            )]),
        )
        .expect("the proposals record");
        delete_app(&db, &app()).expect("the records go");
        assert!(recorded(&db, &cipher, &app()).unwrap().is_empty());
        assert!(taken_roles(&db).unwrap().is_empty());
    }

    // spec: PGDA#allocation
    #[test]
    fn the_names_an_evaluation_proposes_avoid_those_recorded() {
        let db = db();
        let cipher = Cipher::for_tests();
        record(
            &db,
            &cipher,
            &app(),
            &BTreeMap::from([(
                Key::database("orders"),
                allocation("shop_orders", "shop_orders"),
            )]),
        )
        .expect("the proposals record");
        let other = AppName::new("shop-2").unwrap();
        let names = Names::new(
            other.as_str(),
            BTreeMap::new(),
            taken_databases(&db).unwrap(),
            taken_roles(&db).unwrap(),
        );
        // `shop-2` sanitises to `shop_2`, so its names do not meet `shop`'s.
        assert_eq!(
            names
                .get(&Key::database("orders"))
                .expect("a name is free")
                .dbname,
            "shop_2_orders"
        );
        record(&db, &cipher, &other, &names.proposals()).expect("they record beside the first");
    }

    // spec: PGDA#declarations
    #[test]
    fn a_failed_evaluation_leaves_the_recorded_declarations_as_they_are() {
        use crate::runtime::postgres::declarations::Declared;

        let db = db();
        let cipher = Cipher::for_tests();
        let app = app();
        let wanted = Declarations::from([(
            "main".to_owned(),
            Declared {
                declared: true,
                min_major: 18,
                port: 5432,
                connections: crate::defs::postgres::Connections { min: 1, max: 20 },
                extensions: BTreeSet::new(),
                roles: BTreeSet::new(),
            },
        )]);
        let recorded = Recording {
            proposals: BTreeMap::new(),
            declarations: Some(wanted.clone()),
        };
        recorded.record_all(&db, &cipher, &app).expect("records");

        let failed = Recording {
            proposals: BTreeMap::new(),
            declarations: None,
        };
        failed.record_all(&db, &cipher, &app).expect("records");

        assert_eq!(declarations::recorded(&db, &app).expect("reads"), wanted);
        assert!(!failed.is_needed(&wanted));
    }
}
