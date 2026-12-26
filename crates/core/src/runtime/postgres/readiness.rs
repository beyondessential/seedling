//! Keeping each live Postgres database ready on its cluster.
//!
//! One pass looks at every live database mapped to a cluster, creates what is
//! missing and corrects what has drifted, and reports each database ready or
//! not, with the reason. A pass changes nothing on a database that is already
//! ready.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use seedling_protocol::names::{AppName, PostgresClusterName};

use super::{
    admin::{RoleAttributes, Session},
    clusters::ClusterRecord,
    databases,
    declarations::{self, Declared},
    held, mappings,
    names::{Allocation, Key},
    running::Databases,
};
use crate::runtime::{
    db::{Db, DbHandle},
    secrets::Cipher,
};

/// One role of a live Postgres database, under its recorded name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    /// The role's name in the definition, `None` for the owner role.
    pub declared: Option<String>,
    pub name: String,
    pub password: String,
    /// Whether the definition no longer declares the role.
    pub retired: bool,
}

/// A Postgres database that is live on its cluster.
// spec: PGDA#mappings
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub app: AppName,
    pub database: String,
    pub dbname: String,
    pub roles: Vec<Role>,
    pub declared: Declared,
}

impl Live {
    /// The owner role.
    pub fn owner(&self) -> &Role {
        self.roles
            .iter()
            .find(|role| role.declared.is_none())
            .expect("a live database has an owner role")
    }

    /// Who the database is, for a message.
    pub fn who(&self) -> String {
        format!("{}/{}", self.app, self.database)
    }
}

/// The longest one cluster's readiness pass may take.
///
/// The pass runs in the reconcile loop, ahead of the pods it gates, and its
/// statements have no bound of their own: a cluster that accepts its socket
/// and then stops answering, as one whose disk has stalled does, would
/// otherwise hold up every app's workloads on the host for as long as it
/// stayed that way.
// spec: PGDA#readiness
const PASS_TIMEOUT: Duration = Duration::from_secs(60);

/// Whether a live Postgres database is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Ready,
    /// Not ready, for the reason given.
    NotReady(String),
}

impl Standing {
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::NotReady(reason) => Some(reason),
        }
    }
}

/// The Postgres databases live on `cluster`: mapped to it, declared by their
/// app's recorded definition, and of an installed app.
// spec: PGDA#mappings
pub fn live(
    db: &Db,
    cipher: &Cipher,
    cluster: &PostgresClusterName,
) -> rusqlite::Result<Vec<Live>> {
    let mut live = Vec::new();
    let mut names: BTreeMap<AppName, BTreeMap<Key, Allocation>> = BTreeMap::new();
    let installed = installed_apps(db)?;
    for (app, database, declared) in declarations::on_cluster(db, cluster)? {
        if !installed.contains(&app) || !declared.declared {
            continue;
        }
        if !names.contains_key(&app) {
            names.insert(app.clone(), databases::recorded(db, cipher, &app)?);
        }
        if let Some(one) = build_from(&names[&app], &app, &database, declared) {
            live.push(one);
        }
    }
    Ok(live)
}

/// The apps that are installed and not being uninstalled, read in one go for
/// a caller that asks about several.
pub fn installed_apps(db: &Db) -> rusqlite::Result<BTreeSet<AppName>> {
    let mut stmt = db
        .conn
        .prepare("SELECT name FROM registered_apps WHERE installed = 1 AND uninstalling = 0")?;
    stmt.query_map([], |row| row.get(0))?.collect()
}

/// The roles and names of `app`'s Postgres database `database` as recorded,
/// with what its definition declares of it. `None` where no owner role is
/// recorded.
// spec: PGDA#allocation
pub fn build(
    db: &Db,
    cipher: &Cipher,
    app: &AppName,
    database: &str,
    declared: Declared,
) -> rusqlite::Result<Option<Live>> {
    let names = databases::recorded(db, cipher, app)?;
    Ok(build_from(&names, app, database, declared))
}

/// [`build`] from the names already read for `app`, for a caller that builds
/// several of its databases.
pub fn build_from(
    names: &BTreeMap<Key, Allocation>,
    app: &AppName,
    database: &str,
    declared: Declared,
) -> Option<Live> {
    let owner = names.get(&Key::database(database))?;
    let roles = names
        .iter()
        .filter(|(key, _)| key.database == database)
        .map(|(key, allocation)| role_of(key, allocation, &declared))
        .collect();
    Some(Live {
        app: app.clone(),
        database: database.to_owned(),
        dbname: owner.dbname.clone(),
        roles,
        declared,
    })
}

fn role_of(key: &Key, allocation: &Allocation, declared: &Declared) -> Role {
    Role {
        retired: key
            .role
            .as_ref()
            .is_some_and(|role| !declared.roles.contains(role)),
        declared: key.role.clone(),
        name: allocation.role_name.clone(),
        password: allocation.password.clone(),
    }
}

/// What a pass found of each live database, by app and database.
pub type Standings = BTreeMap<(AppName, String), Standing>;

/// How every database of `live` stands on `cluster`, whatever state the
/// cluster is in: brought ready where the cluster runs, and not ready, with
/// why, where it does not or could not be reached.
// spec: PGDA#readiness
pub async fn standings_of(
    sockets: &Path,
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &[Live],
    holds: &Databases,
) -> Standings {
    use super::probe::{self, Reach};

    if live.is_empty() {
        return Standings::new();
    }
    let all = |reason: String| -> Standings {
        live.iter()
            .map(|d| {
                (
                    (d.app.clone(), d.database.clone()),
                    Standing::NotReady(reason.clone()),
                )
            })
            .collect()
    };
    match probe::reach(sockets).await {
        Reach::Accepting { .. } => {
            match tokio::time::timeout(PASS_TIMEOUT, pass(sockets, cluster, db, live, holds)).await
            {
                Ok(Ok(standings)) => standings,
                Ok(Err(e)) => all(format!("it could not be checked: {e}")),
                Err(_) => all(format!(
                    "cluster {} did not answer within {} seconds",
                    cluster.name,
                    PASS_TIMEOUT.as_secs()
                )),
            }
        }
        Reach::NotAccepting => all(format!("cluster {} is not running", cluster.name)),
        Reach::Failed(e) => all(format!("it could not be checked: {e}")),
    }
}

/// Bring every database of `live` ready on `cluster`, whose socket is in
/// `sockets`, and say how each stands.
///
/// An error is that the cluster could not be worked on at all, which leaves
/// none of its databases' standing known.
// spec: PGDA#readiness
pub async fn pass(
    sockets: &Path,
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &[Live],
    holds: &Databases,
) -> Result<Standings, String> {
    let mut standings = Standings::new();
    if live.is_empty() {
        return Ok(standings);
    }
    let admin = Session::connect(sockets, "postgres").await?;
    restrict_default_databases(&admin).await?;
    let available: BTreeSet<String> = admin.available_extensions().await?.into_iter().collect();
    for database in live {
        // The mapping is held against change while the database is worked on,
        // and read again under that guard: `live` was read before it, and a
        // database unmapped since must not have its objects made on the
        // cluster.
        let _hold = holds
            .hold_for_start(&database.app, &database.database)
            .await;
        let (app, name) = (database.app.clone(), database.database.clone());
        let adopting = match db.call(move |db| mappings::get(db, &app, &name)) {
            Ok(Some(mapping)) if mapping.cluster == cluster.name => mapping.adopting,
            Ok(_) => continue,
            Err(e) => {
                standings.insert(
                    (database.app.clone(), database.database.clone()),
                    Standing::NotReady(format!("its mapping could not be read: {e}")),
                );
                continue;
            }
        };
        let standing = match unfinished(cluster, db, database) {
            // spec: PGDA#adoption-of-placed-databases
            // What a restart or a lost connection left of a takeover is gone
            // on with, as every step of one can be made again.
            Ok(None) if adopting => match adopt(sockets, cluster, db, database).await {
                Ok(()) => Ok(Standing::Ready),
                Err(e) => not_ready(e.reason()),
            },
            Ok(None) => ready(sockets, &admin, cluster, db, database, &available).await,
            Ok(Some(reason)) => not_ready(reason),
            Err(e) => Err(e),
        }
        .unwrap_or_else(|e| Standing::NotReady(format!("it could not be made ready: {e}")));
        standings.insert((database.app.clone(), database.database.clone()), standing);
    }
    Ok(standings)
}

/// Stop every role but the superuser from connecting to the databases a
/// cluster starts with, so that an app's roles reach nothing but their own.
// spec: PGDA#roles
async fn restrict_default_databases(admin: &Session) -> Result<(), String> {
    for dbname in ["postgres", "template1"] {
        if admin.public_may_connect(dbname).await? {
            admin.revoke_public_connect(dbname).await?;
        }
    }
    Ok(())
}

/// Why `cluster` runs too old a major version for a database declared as
/// `declared`, where it does.
// spec: PGDA#readiness
pub fn too_old(cluster: &ClusterRecord, declared: &Declared) -> Option<String> {
    (cluster.major < declared.min_major).then(|| {
        format!(
            "cluster {} runs major version {}, and the database needs at least {}",
            cluster.name, cluster.major, declared.min_major
        )
    })
}

/// Which extension the database declares `cluster` cannot create, where there
/// is one, as why the database is not ready.
// spec: PGDA#readiness
fn missing_extension(
    cluster: &ClusterRecord,
    live: &Live,
    available: &BTreeSet<String>,
) -> Option<String> {
    live.declared
        .extensions
        .iter()
        .find(|extension| !available.contains(*extension))
        .map(|missing| {
            format!(
                "cluster {} does not run the extension {missing}",
                cluster.name
            )
        })
}

/// Why nothing is made on `cluster` for the database `live` yet, where a hold
/// or a restore of it there has not finished.
///
/// An object under a recorded name can still be the one being held or the one
/// being restored, and one made beside it would stand in its way.
// spec: PGDA#held-databases
fn unfinished(
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &Live,
) -> Result<Option<String>, String> {
    let (app, database, on) = (
        live.app.clone(),
        live.database.clone(),
        cluster.name.clone(),
    );
    let unfinished = db
        .call(move |db| held::unfinished_of(db, &app, &database, &on))
        .map_err(|e| format!("reading the held databases: {e}"))?;
    Ok(unfinished.map(|one| {
        let what = match one.state {
            held::State::Restoring => "restoring it",
            _ => "holding its previous database",
        };
        format!("{what} on cluster {} has not finished", cluster.name)
    }))
}

fn not_ready(reason: impl Into<String>) -> Result<Standing, String> {
    Ok(Standing::NotReady(reason.into()))
}

async fn ready(
    sockets: &Path,
    admin: &Session,
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &Live,
    available: &BTreeSet<String>,
) -> Result<Standing, String> {
    if let Some(reason) =
        too_old(cluster, &live.declared).or_else(|| missing_extension(cluster, live, available))
    {
        return not_ready(reason);
    }

    let recorded = {
        let (app, database) = (live.app.clone(), live.database.clone());
        db.call(move |db| mappings::objects(db, &app, &database))
            .map_err(|e| format!("reading what is recorded on the cluster: {e}"))?
    };

    // spec: PGDA#mappings
    // An object under a recorded name that the runtime has not recorded is
    // an operator's, and is left as it is.
    let owner = live.owner();
    if !recorded.contains(&None) {
        if admin.database_exists(&live.dbname).await? {
            return not_ready(format!(
                "cluster {} already holds a database named {}, which is not recorded as this \
                 database's; adopt it or remove it",
                cluster.name, live.dbname
            ));
        }
        if admin.role_exists(&owner.name).await? {
            return not_ready(format!(
                "cluster {} already holds a role named {}, which is not recorded as this \
                 database's; adopt it or remove it",
                cluster.name, owner.name
            ));
        }
    }
    for role in live.roles.iter().filter(|role| role.declared.is_some()) {
        if !recorded.contains(&role.declared) && admin.role_exists(&role.name).await? {
            return not_ready(format!(
                "cluster {} already holds a role named {}, which is not recorded as this \
                 database's; adopt it or remove it",
                cluster.name, role.name
            ));
        }
    }

    // A row is written before the statement it covers, so a crash between the
    // two leaves objects the runtime recognises as its own.
    let wanted: Vec<Option<String>> = live.roles.iter().map(|r| r.declared.clone()).collect();
    if wanted.iter().any(|role| !recorded.contains(role)) {
        let (app, database, wanted) = (live.app.clone(), live.database.clone(), wanted);
        db.call(move |db| mappings::record_objects(db, &app, &database, &wanted))
            .map_err(|e| format!("recording what the cluster is to hold: {e}"))?;
    }

    for role in &live.roles {
        ensure_role(admin, role).await?;
    }
    // spec: PGDA#roles
    if admin.database_exists(&live.dbname).await? {
        if admin.database_owner(&live.dbname).await?.as_deref() != Some(owner.name.as_str()) {
            admin.set_database_owner(&live.dbname, &owner.name).await?;
        }
    } else {
        admin.create_database(&live.dbname, &owner.name).await?;
    }
    if admin.public_may_connect(&live.dbname).await? {
        admin.revoke_public_connect(&live.dbname).await?;
    }
    for role in &live.roles {
        if !admin.may_connect(&role.name, &live.dbname).await? {
            admin.grant_connect(&live.dbname, &role.name).await?;
        }
    }
    // spec: PGDB#builder-methods
    let limit = i32::try_from(live.declared.connections.max).unwrap_or(i32::MAX);
    if admin.connection_limit(&live.dbname).await? != Some(limit) {
        admin.set_connection_limit(&live.dbname, limit).await?;
    }

    // spec: PGDA#readiness
    if !live.declared.extensions.is_empty() {
        let session = Session::connect(sockets, &live.dbname).await?;
        let present: BTreeSet<String> = session.extensions().await?.into_iter().collect();
        for extension in live.declared.extensions.difference(&present) {
            session.create_extension(extension).await?;
        }
    }
    Ok(Standing::Ready)
}

/// What adopting a placed database needs the cluster to hold, as found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// The cluster holds a database under the recorded name.
    Placed,
    /// The cluster holds no database under the recorded name.
    Absent,
}

/// Whether the cluster, whose socket is in `sockets`, holds a database under
/// `dbname`.
// spec: PGDA#adoption-of-placed-databases
pub async fn placement(sockets: &Path, dbname: &str) -> Result<Placement, String> {
    let admin = Session::connect(sockets, "postgres").await?;
    Ok(if admin.database_exists(dbname).await? {
        Placement::Placed
    } else {
        Placement::Absent
    })
}

/// Take over the database `live` names on its cluster, which an operator
/// placed there: the objects under the recorded names are `live`'s, the roles
/// are brought into line, the owner role owns the database and everything in
/// it, each role has its recorded password, and each declared extension is
/// created.
///
/// The caller has recorded the objects as the database's.
// spec: PGDA#adoption-of-placed-databases
pub async fn adopt(
    sockets: &Path,
    cluster: &ClusterRecord,
    db: &DbHandle,
    live: &Live,
) -> Result<(), NotAdopted> {
    let admin = Session::connect(sockets, "postgres")
        .await
        .map_err(NotAdopted::Untouched)?;
    let available: BTreeSet<String> = admin
        .available_extensions()
        .await
        .map_err(NotAdopted::Untouched)?
        .into_iter()
        .collect();
    // spec: PGDA#adoption-of-placed-databases
    // Asked before anything is taken over: the takeover sets the roles'
    // passwords and hands over what they own, neither of which can be put
    // back, so a cluster too old for the database is found while the database
    // is still the operator's. An extension the cluster cannot create yet does
    // not stop it, since a cluster gains an extension only once a database
    // that declares it is mapped there.
    if let Some(reason) = too_old(cluster, &live.declared) {
        return Err(NotAdopted::Untouched(reason));
    }

    let taken_over = async {
        let owner = live.owner();
        let held_by = admin.database_owner(&live.dbname).await?;
        for role in &live.roles {
            ensure_role(&admin, role).await?;
            for group in admin.memberships(&role.name).await? {
                admin.revoke_membership(&group, &role.name).await?;
            }
        }
        if held_by.as_deref() != Some(owner.name.as_str()) {
            admin.set_database_owner(&live.dbname, &owner.name).await?;
        }
        let inside = Session::connect(sockets, &live.dbname).await?;
        // spec: PGDA#adoption-of-placed-databases
        // Everything the database's own owner held follows the database,
        // which covers the kinds of object a placed database can hold, and
        // then whatever a role of another host still owns of the kinds an
        // app's database holds.
        if let Some(previous) = held_by.filter(|held| held != owner.name.as_str()) {
            inside.reassign_owned(&previous, &owner.name).await?;
        }
        inside.take_ownership(&owner.name).await?;
        let (app, database) = (live.app.clone(), live.database.clone());
        db.call(move |db| mappings::end_adoption(db, &app, &database))
            .map_err(|e| format!("recording that the database is taken over: {e}"))?;
        match ready(sockets, &admin, cluster, db, live, &available).await? {
            Standing::Ready => Ok(()),
            Standing::NotReady(reason) => Err(reason),
        }
    }
    .await;
    taken_over.map_err(NotAdopted::TakenOver)
}

/// Why an adoption did not finish.
// spec: PGDA#adoption-of-placed-databases
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAdopted {
    /// The cluster cannot hold the database, found before anything was taken
    /// over, so the database is as the operator left it.
    Untouched(String),
    /// The takeover had begun, so the database and its roles are the
    /// runtime's now, and it is not ready for the reason given.
    TakenOver(String),
}

impl NotAdopted {
    pub fn reason(&self) -> &str {
        match self {
            Self::Untouched(reason) | Self::TakenOver(reason) => reason,
        }
    }
}

/// Create `role`, or correct it, so that it is as its record and its
/// definition say.
// spec: PGDA#roles
async fn ensure_role(admin: &Session, role: &Role) -> Result<(), String> {
    let wanted = if role.retired {
        RoleAttributes::RETIRED
    } else {
        RoleAttributes::APP
    };
    match admin.role_attributes(&role.name).await? {
        None => {
            admin
                .create_role(&role.name, wanted, &role.password)
                .await?;
            return Ok(());
        }
        Some(have) if have != wanted => admin.set_role_attributes(&role.name, wanted).await?,
        Some(_) => {}
    }
    if admin.password_is(&role.name, &role.password).await? != Some(true) {
        admin.set_password(&role.name, &role.password).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
