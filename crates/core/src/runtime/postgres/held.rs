//! What the runtime has recorded of held databases: those it keeps on a
//! cluster under names of their own, after their app stopped using them.
//!
//! Exactly one record owns a database on a cluster at any moment. While its
//! app uses it that is `postgres_database_objects`; recording a hold moves it
//! to the held database's record in one commit, and undoing the hold moves it
//! back. A retried uninstall or a second unmapping therefore finds nothing
//! left to hold.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::names::{AppName, HeldDatabaseId, PostgresClusterName};

use super::{
    admin::Rename,
    databases,
    mappings::{self, Mapping},
    names::{self, Allocation, Key, Names},
};
use crate::runtime::{db::Db, secrets::Cipher};

/// The `role` column of the owner role, which no declaration names.
const OWNER: &str = "";

/// Why a database was held.
// spec: PGDA#held-databases
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    Uninstall,
    Unmapping,
    /// Its mapping was moved to this cluster.
    Remapping(PostgresClusterName),
    Deregistration,
}

impl Cause {
    fn columns(&self) -> (&'static str, Option<&PostgresClusterName>) {
        match self {
            Self::Uninstall => ("uninstall", None),
            Self::Unmapping => ("unmapping", None),
            Self::Remapping(to) => ("remapping", Some(to)),
            Self::Deregistration => ("deregistration", None),
        }
    }

    fn of(cause: &str, remapped_to: Option<PostgresClusterName>) -> Option<Self> {
        match (cause, remapped_to) {
            ("uninstall", None) => Some(Self::Uninstall),
            ("unmapping", None) => Some(Self::Unmapping),
            ("remapping", Some(to)) => Some(Self::Remapping(to)),
            ("deregistration", None) => Some(Self::Deregistration),
            _ => None,
        }
    }
}

/// The reason, for a person to read.
// spec: PGM#held-databases
impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Uninstall => f.write_str("App uninstalled"),
            Self::Unmapping => f.write_str("Unmapped"),
            Self::Remapping(to) => write!(f, "Remapped to {to}"),
            Self::Deregistration => f.write_str("App removed"),
        }
    }
}

/// How far the work on a held database has come. Every state but [`Held`] is
/// unfinished work on the cluster, which only goes forward after a restart.
///
/// [`Held`]: State::Held
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Recorded, and being renamed to its held names.
    Holding,
    Held,
    /// Mapped again, and being renamed to its recorded names.
    Restoring,
    Dropping,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            Self::Holding => "holding",
            Self::Held => "held",
            Self::Restoring => "restoring",
            Self::Dropping => "dropping",
        }
    }

    fn of(state: &str) -> Option<Self> {
        [Self::Holding, Self::Held, Self::Restoring, Self::Dropping]
            .into_iter()
            .find(|s| s.as_str() == state)
    }
}

/// One role held with a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRole {
    /// The role's name in the definition, `None` for the owner role.
    pub declared: Option<String>,
    /// Its name on the cluster while it is held.
    pub name: String,
    /// The recorded name a hold renames it from and a restore renames it to.
    pub recorded_name: String,
}

/// A held database as the runtime records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldDatabase {
    pub id: HeldDatabaseId,
    pub app: AppName,
    pub database: String,
    pub cluster: PostgresClusterName,
    /// Its name on the cluster while it is held.
    pub dbname: String,
    /// The recorded name a hold renames it from and a restore renames it to.
    pub recorded_dbname: String,
    pub cause: Cause,
    pub state: State,
    pub held_at: String,
    pub roles: Vec<HeldRole>,
}

impl HeldDatabase {
    /// The renaming that holds it.
    pub fn to_held(&self) -> Rename {
        Rename {
            database: (self.recorded_dbname.clone(), self.dbname.clone()),
            roles: self
                .roles
                .iter()
                .map(|role| (role.recorded_name.clone(), role.name.clone()))
                .collect(),
        }
    }

    /// The renaming that gives it back its recorded names.
    pub fn to_recorded(&self) -> Rename {
        let held = self.to_held();
        Rename {
            database: (held.database.1, held.database.0),
            roles: held
                .roles
                .into_iter()
                .map(|(from, to)| (to, from))
                .collect(),
        }
    }

    /// Which database it was, for a message.
    pub fn who(&self) -> String {
        format!("{}/{}", self.app, self.database)
    }
}

/// A Postgres database whose objects on its cluster the runtime has recorded
/// as its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owned {
    pub mapping: Mapping,
    pub dbname: String,
    /// Each recorded role: its name in the definition, `None` for the owner
    /// role, and its recorded name.
    pub roles: Vec<(Option<String>, String)>,
}

impl Owned {
    pub fn who(&self) -> String {
        format!("{}/{}", self.mapping.app, self.mapping.database)
    }
}

/// What the runtime has recorded on its cluster of `app`'s Postgres database
/// `database`, `None` where it has recorded nothing.
///
/// Objects are recorded before the statements that make them, so nothing
/// recorded is the runtime having made nothing.
// spec: PGDA#removing-a-mapping
pub fn owned(db: &Db, app: &AppName, database: &str) -> rusqlite::Result<Option<Owned>> {
    let Some(mapping) = mappings::get(db, app, database)? else {
        return Ok(None);
    };
    let mut stmt = db.conn.prepare(
        "SELECT o.role, n.dbname, n.role_name FROM postgres_database_objects o \
         LEFT JOIN postgres_database_names n \
           ON n.app = o.app AND n.database = o.database AND n.role = o.role \
         WHERE o.app = ?1 AND o.database = ?2 ORDER BY o.role",
    )?;
    let rows = stmt
        .query_map(params![app, database], |row| {
            // An object with no recorded name is a record that contradicts
            // itself, which reading a null as text reports.
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let Some((_, dbname, _)) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Owned {
        dbname: dbname.clone(),
        roles: rows
            .iter()
            .map(|(role, _, name)| ((role != OWNER).then(|| role.clone()), name.clone()))
            .collect(),
        mapping,
    }))
}

const COLUMNS: &str = "id, app, database, cluster, dbname, recorded_dbname, cause, remapped_to, \
                       state, held_at";

fn unreadable(column: usize, what: &str, value: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        format!("{value:?} is no {what}").into(),
    )
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HeldDatabase> {
    let id: String = row.get(0)?;
    let cause: String = row.get(6)?;
    let state: String = row.get(8)?;
    Ok(HeldDatabase {
        id: id
            .parse()
            .map_err(|_| unreadable(0, "held database's identifier", &id))?,
        app: row.get(1)?,
        database: row.get(2)?,
        cluster: row.get(3)?,
        dbname: row.get(4)?,
        recorded_dbname: row.get(5)?,
        cause: Cause::of(&cause, row.get(7)?)
            .ok_or_else(|| unreadable(6, "cause of a hold", &cause))?,
        state: State::of(&state).ok_or_else(|| unreadable(8, "held database's state", &state))?,
        held_at: row.get(9)?,
        roles: Vec::new(),
    })
}

fn with_roles(db: &Db, held: &mut HeldDatabase) -> rusqlite::Result<()> {
    let mut stmt = db.conn.prepare(
        "SELECT role, role_name, recorded_role_name FROM postgres_held_database_roles \
         WHERE held_id = ?1 ORDER BY role",
    )?;
    held.roles = stmt
        .query_map([held.id.to_string()], |row| {
            let role: String = row.get(0)?;
            Ok(HeldRole {
                declared: (role != OWNER).then_some(role),
                name: row.get(1)?,
                recorded_name: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(())
}

/// The held databases `condition` picks, with their roles, by cluster, app,
/// database and id.
///
/// One record that cannot be read fails the whole reading, so that none is
/// left out unsaid.
// spec: PGM#held-databases
fn select(
    db: &Db,
    condition: &str,
    values: impl rusqlite::Params,
) -> rusqlite::Result<Vec<HeldDatabase>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_held_databases WHERE {condition} \
         ORDER BY cluster, app, database, id"
    ))?;
    let mut held = stmt
        .query_map(values, from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for one in &mut held {
        with_roles(db, one)?;
    }
    Ok(held)
}

/// The held database `id`, whatever its state.
pub fn get(db: &Db, id: HeldDatabaseId) -> rusqlite::Result<Option<HeldDatabase>> {
    Ok(select(db, "id = ?1", [id.to_string()])?.pop())
}

/// Every held database, whatever its state, by cluster, app, database and id.
// spec: PGM#held-databases
pub fn list(db: &Db) -> rusqlite::Result<Vec<HeldDatabase>> {
    select(db, "TRUE", [])
}

/// The held databases with unfinished work.
// spec: PGDA#held-databases
pub fn unfinished(db: &Db) -> rusqlite::Result<Vec<HeldDatabase>> {
    select(db, "state <> 'held'", [])
}

/// The held databases on `cluster`, whatever their state.
// spec: PGCL#cluster-deletion
pub fn on(db: &Db, cluster: &PostgresClusterName) -> rusqlite::Result<Vec<HeldDatabase>> {
    select(db, "cluster = ?1", [cluster])
}

/// Whether a held database's record is one an operator is told of: a
/// database being restored is mapped again, and stands there instead.
// spec: PGDA#held-databases
pub fn is_shown(held: &HeldDatabase) -> bool {
    held.state != State::Restoring
}

/// The unfinished work on `app`'s Postgres database `database` on `cluster`
/// that keeps the runtime from working under its recorded names there: a hold
/// or a restore that has not finished.
// spec: PGDA#held-databases
pub fn unfinished_of(
    db: &Db,
    app: &AppName,
    database: &str,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<Option<HeldDatabase>> {
    let found = select(
        db,
        "app = ?1 AND database = ?2 AND cluster = ?3 AND state IN ('holding', 'restoring')",
        params![app, database, cluster],
    )?;
    Ok(found.into_iter().next())
}

/// Which of the names a proposal gives a database and a role a held database
/// has, if either.
// spec: PGDA#allocation
pub fn name_held(db: &Db, dbname: &str, role_name: &str) -> rusqlite::Result<Option<String>> {
    db.conn
        .query_row(
            "SELECT dbname FROM postgres_held_databases WHERE dbname = ?1 \
             UNION ALL \
             SELECT role_name FROM postgres_held_database_roles WHERE role_name = ?2 LIMIT 1",
            [dbname, role_name],
            |row| row.get(0),
        )
        .optional()
}

/// The names a cluster holds, as read from it, with whether each role can log
/// in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnCluster {
    pub databases: BTreeSet<String>,
    pub roles: BTreeMap<String, bool>,
}

/// What becomes of the mapping in the commit that records a hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingChange {
    Keep,
    Remove,
    /// Move it to another cluster, by adopting the objects of these roles
    /// there.
    MoveTo {
        cluster: PostgresClusterName,
        roles: Vec<Option<String>>,
    },
}

/// Make `change` to `mapping`, in the caller's transaction, with what was
/// recorded on the cluster it leaves forgotten.
// spec: PGDA#held-databases
pub fn change_mapping(db: &Db, mapping: &Mapping, change: &MappingChange) -> rusqlite::Result<()> {
    let (app, database) = (&mapping.app, mapping.database.as_str());
    mappings::forget_objects(db, app, database)?;
    match change {
        MappingChange::Keep => {}
        MappingChange::Remove => {
            mappings::remove(db, app, database)?;
        }
        MappingChange::MoveTo { cluster, roles } => {
            // spec: PGDA#remapping
            // A remapping adopts the database on the target cluster.
            if !mappings::move_to(db, app, database, cluster)? {
                return Err(rusqlite::Error::StatementChangedRows(0));
            }
            mappings::record_objects(db, app, database, roles)?;
        }
    }
    Ok(())
}

/// Record that `owned` is being held, in the caller's transaction: the held
/// database takes its objects over, under names free among those recorded and
/// those `on_cluster`.
///
/// A role the runtime recorded and never came to create is not on the cluster
/// and is not held.
// spec: PGDA#held-databases
pub fn record(
    db: &Db,
    owned: &Owned,
    cause: &Cause,
    on_cluster: &OnCluster,
) -> rusqlite::Result<HeldDatabase> {
    let (app, database) = (&owned.mapping.app, owned.mapping.database.as_str());
    let recorded_databases = databases::taken_databases(db)?;
    let mut recorded_roles = databases::taken_roles(db)?;
    let dbname = names::held(&[app.as_str(), database], |name| {
        crate::reserved::is_reserved_postgres_database(name)
            || recorded_databases.contains(name)
            || on_cluster.databases.contains(name)
    });
    let mut roles = Vec::new();
    for (declared, recorded_name) in &owned.roles {
        if !on_cluster.roles.contains_key(recorded_name) {
            continue;
        }
        let mut parts = vec![app.as_str(), database];
        parts.extend(declared.as_deref());
        let name = names::held(&parts, |name| {
            crate::reserved::is_reserved_postgres_role(name)
                || recorded_roles.contains(name)
                || on_cluster.roles.contains_key(name)
        });
        recorded_roles.insert(name.clone());
        roles.push(HeldRole {
            declared: declared.clone(),
            name,
            recorded_name: recorded_name.clone(),
        });
    }
    let held = HeldDatabase {
        id: HeldDatabaseId::generate(),
        app: app.clone(),
        database: database.to_owned(),
        cluster: owned.mapping.cluster.clone(),
        dbname,
        recorded_dbname: owned.dbname.clone(),
        cause: cause.clone(),
        state: State::Holding,
        held_at: jiff::Timestamp::now().to_string(),
        roles,
    };
    let (cause, remapped_to) = held.cause.columns();
    db.conn.execute(
        &format!(
            "INSERT INTO postgres_held_databases ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ),
        params![
            held.id.to_string(),
            held.app,
            held.database,
            held.cluster,
            held.dbname,
            held.recorded_dbname,
            cause,
            remapped_to,
            held.state.as_str(),
            held.held_at,
        ],
    )?;
    for role in &held.roles {
        db.conn.execute(
            "INSERT INTO postgres_held_database_roles \
             (held_id, role, role_name, recorded_role_name) VALUES (?1, ?2, ?3, ?4)",
            params![
                held.id.to_string(),
                role.declared.as_deref().unwrap_or(OWNER),
                role.name,
                role.recorded_name,
            ],
        )?;
    }
    Ok(held)
}

/// Undo a hold in the caller's transaction: its record goes, and the mapping
/// and the objects recorded under it are again as `owned` had them.
// spec: PGDA#held-databases
pub fn undo_hold(db: &Db, held: &HeldDatabase, owned: &Owned) -> rusqlite::Result<()> {
    discard(db, held.id)?;
    put_mapping_back(db, &owned.mapping, Some(owned))
}

/// Put a mapping back in the caller's transaction, with what was recorded on
/// its cluster, `None` for nothing.
// spec: PGDA#held-databases
pub fn put_mapping_back(db: &Db, mapping: &Mapping, owned: Option<&Owned>) -> rusqlite::Result<()> {
    let (app, database) = (&mapping.app, mapping.database.as_str());
    mappings::put_back(db, mapping)?;
    mappings::forget_objects(db, app, database)?;
    let roles = owned.into_iter().flat_map(|owned| &owned.roles);
    mappings::record_objects(db, app, database, roles.map(|(role, _)| role))
}

/// Move a held database from state `from` to `to`, in the caller's
/// transaction. Refuses where it is in any other state, or gone: whoever asks
/// holds its cluster's lock and has read the state under it.
pub fn set_state(db: &Db, id: HeldDatabaseId, from: State, to: State) -> rusqlite::Result<()> {
    let changed = db.conn.execute(
        "UPDATE postgres_held_databases SET state = ?3 WHERE id = ?1 AND state = ?2",
        params![id.to_string(), from.as_str(), to.as_str()],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(rusqlite::Error::StatementChangedRows(changed))
    }
}

/// Discard a held database's record, its roles' included.
// spec: PGDA#held-databases
pub fn discard(db: &Db, id: HeldDatabaseId) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM postgres_held_database_roles WHERE held_id = ?1",
        [id.to_string()],
    )?;
    db.conn.execute(
        "DELETE FROM postgres_held_databases WHERE id = ?1",
        [id.to_string()],
    )?;
    Ok(())
}

/// Discard the record of every held database on `cluster`, in the caller's
/// transaction.
// spec: PGCL#cluster-deletion
pub fn discard_on_cluster(db: &Db, cluster: &PostgresClusterName) -> rusqlite::Result<()> {
    for held in on(db, cluster)? {
        discard(db, held.id)?;
    }
    Ok(())
}

/// A restore as recorded.
#[derive(Debug, Clone)]
pub struct Restore {
    /// The held database, with the recorded names it is being given.
    pub held: HeldDatabase,
    /// The names recorded for roles that had none, which undoing the restore
    /// takes back.
    allocated: BTreeMap<Key, Allocation>,
}

/// What recording a restore came to.
#[derive(Debug, Clone)]
pub enum Restoring {
    Recorded(Box<Restore>),
    /// The cluster has an object under a name the database is to have.
    // spec: PGDA#held-databases
    Occupied(String),
    AlreadyMapped,
    /// Nothing is recorded of a Postgres database of its app and name.
    NoDatabase,
}

/// Record, in the caller's transaction, that `held` is being restored: its
/// Postgres database is mapped to its cluster with every object under it
/// recorded, and each held role that has no recorded name is given one.
// spec: PGDA#held-databases
pub fn begin_restore(
    db: &Db,
    cipher: &Cipher,
    held: &HeldDatabase,
    on_cluster: &OnCluster,
) -> Result<Restoring, databases::RecordError> {
    let (app, database) = (&held.app, held.database.as_str());
    let recorded = databases::recorded(db, cipher, app)?;
    let Some(owner) = recorded.get(&Key::database(database)).cloned() else {
        return Ok(Restoring::NoDatabase);
    };
    if mappings::get(db, app, database)?.is_some() {
        return Ok(Restoring::AlreadyMapped);
    }

    let mut taken_roles = databases::taken_roles(db)?;
    taken_roles.extend(on_cluster.roles.keys().cloned());
    let names = Names::new(
        app.as_str(),
        recorded.clone(),
        databases::taken_databases(db)?,
        taken_roles,
    );
    let mut restored = held.clone();
    restored.recorded_dbname = owner.dbname.clone();
    restored.state = State::Restoring;
    for role in &mut restored.roles {
        let key = Key {
            database: database.to_owned(),
            role: role.declared.clone(),
        };
        role.recorded_name = names
            .get(&key)
            .map_err(|e| {
                databases::RecordError::Failed(rusqlite::Error::ToSqlConversionFailure(
                    e.to_string().into(),
                ))
            })?
            .role_name;
    }
    let allocated = names.proposals();

    // spec: PGDA#held-databases
    let of_database = || recorded.iter().filter(|(key, _)| key.database == database);
    if on_cluster.databases.contains(&owner.dbname) {
        return Ok(Restoring::Occupied(format!("a database {}", owner.dbname)));
    }
    for (_, allocation) in of_database() {
        if on_cluster.roles.contains_key(&allocation.role_name) {
            return Ok(Restoring::Occupied(format!(
                "a role {}",
                allocation.role_name
            )));
        }
    }

    if !mappings::insert(db, app, database, &held.cluster, false)? {
        return Ok(Restoring::AlreadyMapped);
    }
    databases::record(db, cipher, app, &allocated)?;
    let roles: Vec<Option<String>> = of_database()
        .map(|(key, _)| key.role.clone())
        .chain(allocated.keys().map(|key| key.role.clone()))
        .collect();
    mappings::record_objects(db, app, database, &roles)?;
    set_state(db, held.id, State::Held, State::Restoring)?;
    db.conn.execute(
        "UPDATE postgres_held_databases SET recorded_dbname = ?2 WHERE id = ?1",
        params![held.id.to_string(), restored.recorded_dbname],
    )?;
    for role in &restored.roles {
        db.conn.execute(
            "UPDATE postgres_held_database_roles SET recorded_role_name = ?3 \
             WHERE held_id = ?1 AND role = ?2",
            params![
                held.id.to_string(),
                role.declared.as_deref().unwrap_or(OWNER),
                role.recorded_name,
            ],
        )?;
    }
    Ok(Restoring::Recorded(Box::new(Restore {
        held: restored,
        allocated,
    })))
}

/// Undo a restore in the caller's transaction: the database is held and not
/// mapped, and the names recorded for the restore are free again.
// spec: PGDA#held-databases
pub fn undo_restore(db: &Db, restore: &Restore) -> rusqlite::Result<()> {
    let held = &restore.held;
    mappings::remove(db, &held.app, &held.database)?;
    set_state(db, held.id, State::Restoring, State::Held)?;
    databases::forget(db, &held.app, restore.allocated.keys())
}

#[cfg(test)]
mod tests;
