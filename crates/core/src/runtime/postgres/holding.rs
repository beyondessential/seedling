//! Holding, restoring and dropping apps' databases on their clusters.
//!
//! Each is recorded before it touches the cluster, so that what a restart
//! interrupts is finished afterwards by [`settle`]. The caller holds the
//! cluster's lock and the database's own throughout.
//!
//! Undoing is only for whoever is still running the operation, which has in
//! memory what the undoing needs. An operation whose outcome cannot be told,
//! or whose undoing fails, is left recorded as unfinished, and goes forward.

use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

use seedling_protocol::{
    actor::Actor,
    events::EventSender,
    names::{AppName, PostgresClusterName},
};

use super::{
    admin::{Failure, Rename, Session},
    clusters::ClusterRecord,
    declarations,
    held::{self, Cause, HeldDatabase, OnCluster, Owned, Restore, State},
    mappings,
    probe::{self, Reach},
    readiness::{self, NotAdopted},
};
use crate::runtime::{
    db::{Db, DbHandle},
    secrets::Cipher,
};

/// The longest one step of the work on a cluster may take. The reconcile loop
/// runs these, and a cluster can accept a connection and then stop answering.
const STEP_TIMEOUT: Duration = Duration::from_secs(45);

/// How often a renaming is tried while sessions keep connecting to the
/// database it is to rename.
const RENAME_ATTEMPTS: u32 = 3;

/// The cluster worked on, and what the work needs of the runtime.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub cluster: &'a ClusterRecord,
    pub sockets: &'a Path,
    pub db: &'a DbHandle,
    pub cipher: &'a Arc<Cipher>,
}

/// Why an operation on a cluster's databases did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotDone {
    /// Everything is as it was before the operation.
    Unchanged(String),
    /// The operation is recorded and unfinished, and the reconciler finishes
    /// it once the cluster can be worked on.
    Unfinished(String),
}

impl NotDone {
    pub fn reason(&self) -> &str {
        match self {
            Self::Unchanged(reason) | Self::Unfinished(reason) => reason,
        }
    }
}

impl std::fmt::Display for NotDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

/// Run one step of the work on a cluster, giving up on it after
/// [`STEP_TIMEOUT`].
async fn within<T>(what: &str, step: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    match tokio::time::timeout(STEP_TIMEOUT, step).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "{what} took longer than {} seconds",
            STEP_TIMEOUT.as_secs()
        )),
    }
}

/// Connect to the cluster to work on its databases, saying plainly where it
/// is not running.
// spec: PGDA#held-databases
async fn connect(place: &Place<'_>) -> Result<Session, String> {
    match probe::reach(place.sockets).await {
        Reach::Accepting { .. } => Session::connect(place.sockets, "postgres").await,
        Reach::NotAccepting => Err(format!("cluster {} is not running", place.cluster.name)),
        Reach::Failed(e) => Err(format!(
            "cluster {} could not be reached: {e}",
            place.cluster.name
        )),
    }
}

/// The names the cluster holds.
pub async fn on_cluster(place: &Place<'_>) -> Result<OnCluster, String> {
    within("listing what the cluster holds", async {
        let admin = connect(place).await?;
        names_on(&admin).await
    })
    .await
}

async fn names_on(admin: &Session) -> Result<OnCluster, String> {
    Ok(OnCluster {
        databases: admin.every_database().await?,
        roles: admin.every_role().await?,
    })
}

/// What a cluster holds of a Postgres database the runtime recorded there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Nothing,
    /// Roles without the database, which a creation that stopped between the
    /// two leaves.
    RolesOnly(Vec<String>),
    /// The database, beside the names the cluster holds.
    Database(OnCluster),
}

/// What the cluster holds of `owned`.
// spec: PGDA#removing-a-mapping
pub async fn look(place: &Place<'_>, owned: &Owned) -> Result<Found, String> {
    let names = on_cluster(place).await?;
    if names.databases.contains(&owned.dbname) {
        return Ok(Found::Database(names));
    }
    let roles: Vec<String> = owned
        .roles
        .iter()
        .map(|(_, name)| name.clone())
        .filter(|name| names.roles.contains_key(name))
        .collect();
    Ok(if roles.is_empty() {
        Found::Nothing
    } else {
        Found::RolesOnly(roles)
    })
}

/// Why one of `roles` cannot be dropped with the database `dbname`: it owns
/// something, or has a privilege on something, outside it.
async fn check_droppable(admin: &Session, roles: &[String], dbname: &str) -> Result<(), String> {
    for role in roles {
        let outside = admin.dependents_outside(role, dbname).await?;
        if !outside.is_empty() {
            return Err(format!(
                "the role {role} owns or has privileges on {}",
                outside.join(", ")
            ));
        }
    }
    Ok(())
}

/// Drop the roles of `owned` the cluster holds without their database.
// spec: PGDA#held-databases
pub async fn drop_left_roles(
    place: &Place<'_>,
    owned: &Owned,
    roles: &[String],
) -> Result<(), String> {
    within("dropping the roles left without their database", async {
        let admin = connect(place).await?;
        check_droppable(&admin, roles, &owned.dbname).await?;
        admin.drop_roles(roles).await
    })
    .await
}

/// A hold whose renaming is done, by whoever can still undo it.
#[derive(Debug, Clone)]
pub struct Hold {
    pub held: HeldDatabase,
    owned: Owned,
    /// The roles that could log in before it, under their recorded names.
    logins: Vec<String>,
}

impl Hold {
    /// The hold recorded as `held` of what `owned` had, on a cluster that held
    /// `names`.
    pub fn new(held: HeldDatabase, owned: Owned, names: &OnCluster) -> Self {
        let logins = held
            .roles
            .iter()
            .map(|role| role.recorded_name.clone())
            .filter(|name| names.roles.get(name) == Some(&true))
            .collect();
        Self {
            held,
            owned,
            logins,
        }
    }
}

/// How a renaming came out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Renamed {
    Yes,
    /// Every name is as it was.
    No(String),
    /// Whether the names changed could not be told.
    Unknown(String),
}

/// Which of its two sets of names a held database has on its cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Naming {
    Held,
    Recorded,
}

/// The names `held` has on the cluster, `None` where the cluster has a
/// database under neither.
///
/// The held name settles it wherever it is there: nothing but this record
/// ever takes it, while an operator can place another database under the
/// recorded one.
fn named(names: &OnCluster, held: &HeldDatabase) -> Option<Naming> {
    if names.databases.contains(&held.dbname) {
        Some(Naming::Held)
    } else if names.databases.contains(&held.recorded_dbname) {
        Some(Naming::Recorded)
    } else {
        None
    }
}

/// The renaming that takes `held` to `to`, less the roles the cluster does not
/// hold under the name they are renamed from, as where one was dropped by
/// hand.
fn renaming(names: &OnCluster, held: &HeldDatabase, to: Naming) -> Rename {
    let mut rename = match to {
        Naming::Held => held.to_held(),
        Naming::Recorded => held.to_recorded(),
    };
    rename
        .roles
        .retain(|(from, _)| names.roles.contains_key(from));
    rename
}

/// Rename a database and its roles, ending the sessions connected to it.
///
/// A renaming the server did not answer for may still be committing, so its
/// server process is ended before the names are looked at.
// spec: PGDA#held-databases
async fn rename(place: &Place<'_>, held: &HeldDatabase, to: Naming) -> Renamed {
    let admin = match within("connecting to the cluster", connect(place)).await {
        Ok(admin) => admin,
        // Nothing was sent, and the cluster cannot be asked for its names.
        Err(e) => return Renamed::Unknown(e),
    };
    let prepared = within("preparing to rename the database", async {
        let names = names_on(&admin).await?;
        Ok((admin.backend_pid().await?, names))
    })
    .await;
    let (pid, wanted) = match prepared {
        Ok((pid, names)) => match named(&names, held) {
            Some(now) if now == to => return Renamed::Yes,
            Some(_) => (pid, renaming(&names, held, to)),
            None => {
                return Renamed::No(format!(
                    "cluster {} no longer holds the database",
                    place.cluster.name
                ));
            }
        },
        Err(e) => return Renamed::Unknown(e),
    };

    let attempt = async {
        let mut attempts = 0;
        loop {
            admin
                .end_sessions(&wanted.database.0)
                .await
                .map_err(Failure::Refused)?;
            attempts += 1;
            match admin.rename(&wanted).await {
                Err(Failure::Refused(reason)) => {
                    let again = attempts < RENAME_ATTEMPTS
                        && admin
                            .has_sessions(&wanted.database.0)
                            .await
                            .unwrap_or(false);
                    if !again {
                        return Err(Failure::Refused(reason));
                    }
                }
                other => return other,
            }
        }
    };
    let reason = match tokio::time::timeout(STEP_TIMEOUT, attempt).await {
        Ok(Ok(())) => return Renamed::Yes,
        Ok(Err(Failure::Refused(reason))) => return Renamed::No(reason),
        Ok(Err(Failure::Lost(reason))) => reason,
        Err(_) => format!(
            "renaming the database took longer than {} seconds",
            STEP_TIMEOUT.as_secs()
        ),
    };
    drop(admin);
    let found = within("finding out how the renaming ended", async {
        let admin = connect(place).await?;
        if !admin.end_session(pid).await? {
            return Err("the session renaming the database is still running".to_owned());
        }
        Ok(named(&names_on(&admin).await?, held))
    })
    .await;
    match found {
        Ok(Some(now)) if now == to => Renamed::Yes,
        Ok(Some(_)) => Renamed::No(reason),
        Ok(None) => Renamed::Unknown(format!("{reason}; the database is under neither name")),
        Err(e) => Renamed::Unknown(format!("{reason}; {e}")),
    }
}

/// Stop `held`'s roles from logging in, under whichever names they have.
async fn stop_logins(place: &Place<'_>, held: &HeldDatabase) -> Result<(), String> {
    within("stopping the roles from logging in", async {
        let admin = connect(place).await?;
        let names = names_on(&admin).await?;
        let naming = named(&names, held);
        let roles: Vec<String> = held
            .roles
            .iter()
            .map(|role| match naming {
                Some(Naming::Held) => &role.name,
                Some(Naming::Recorded) | None => &role.recorded_name,
            })
            .filter(|name| names.roles.get(*name) == Some(&true))
            .cloned()
            .collect();
        admin.set_logins(&roles, false).await
    })
    .await
}

async fn log_in_again(place: &Place<'_>, roles: &[String]) -> Result<(), String> {
    within("letting the roles log in again", async {
        connect(place).await?.set_logins(roles, true).await
    })
    .await
}

fn commit<T: Send + 'static>(
    db: &DbHandle,
    change: impl FnOnce(&Db) -> rusqlite::Result<T> + Send + 'static,
) -> rusqlite::Result<T> {
    db.call(move |db| db.atomically(change))
}

/// Set aside the database a recorded hold is of: its roles stop logging in,
/// its sessions end, and it and its roles take their held names.
///
/// Where the cluster refuses, everything is put back as it was before the
/// hold was recorded.
// spec: PGDA#held-databases
pub async fn carry_out(place: &Place<'_>, hold: &Hold) -> Result<(), NotDone> {
    let reason = match stop_logins(place, &hold.held).await {
        Ok(()) => match rename(place, &hold.held, Naming::Held).await {
            Renamed::Yes => return Ok(()),
            Renamed::No(reason) => reason,
            Renamed::Unknown(reason) => return Err(NotDone::Unfinished(reason)),
        },
        Err(reason) => reason,
    };
    match undo(place, hold).await {
        Ok(()) => Err(NotDone::Unchanged(reason)),
        Err(undoing) => Err(NotDone::Unfinished(format!(
            "{reason}, and putting it back failed: {undoing}"
        ))),
    }
}

/// Put a hold's database back as it was: under its recorded names, with the
/// roles that could log in logging in again, and its record and mapping
/// undone. An error leaves the hold recorded as unfinished.
// spec: PGDA#held-databases
pub async fn undo(place: &Place<'_>, hold: &Hold) -> Result<(), String> {
    match rename(place, &hold.held, Naming::Recorded).await {
        Renamed::Yes => {}
        Renamed::No(reason) | Renamed::Unknown(reason) => return Err(reason),
    }
    log_in_again(place, &hold.logins).await?;
    let (held, owned) = (hold.held.clone(), hold.owned.clone());
    commit(place.db, move |db| held::undo_hold(db, &held, &owned))
        .map_err(|e| format!("undoing the hold's record: {e}"))
}

/// Record that a hold's database is set aside, which ends it.
// spec: PGDA#held-databases
pub fn finish(db: &DbHandle, held: &HeldDatabase) -> rusqlite::Result<()> {
    let id = held.id;
    commit(db, move |db| {
        held::set_state(db, id, State::Holding, State::Held)
    })
}

/// The commit that records a hold, or that there is nothing to hold, with the
/// change of mapping it is made for.
pub type Commit = Box<dyn FnOnce(&Db) -> rusqlite::Result<Option<HeldDatabase>> + Send>;

/// Hold what the cluster holds of `owned`, with `change` made to its mapping
/// in the commit that records it, which `record` makes. `None` is that there
/// was nothing to hold, with the mapping changed all the same.
// spec: PGDA#held-databases
pub async fn hold(
    place: &Place<'_>,
    owned: &Owned,
    cause: Cause,
    change: held::MappingChange,
    record: impl FnOnce(Commit) -> Result<Option<HeldDatabase>, String>,
) -> Result<Option<Hold>, NotDone> {
    let found = look(place, owned)
        .await
        .map_err(|e| NotDone::Unchanged(could_not_tell(place, &owned.mapping.database, &e)))?;
    let names = match found {
        Found::Nothing => None,
        Found::RolesOnly(roles) => {
            drop_left_roles(place, owned, &roles)
                .await
                .map_err(NotDone::Unchanged)?;
            None
        }
        Found::Database(names) => Some(names),
    };
    let (of, on) = (owned.clone(), names.clone());
    let recorded = record(Box::new(move |db| {
        let held = on
            .map(|names| held::record(db, &of, &cause, &names))
            .transpose()?;
        held::change_mapping(db, &of.mapping, &change)?;
        Ok(held)
    }))
    .map_err(NotDone::Unchanged)?;
    let Some((held, names)) = recorded.zip(names) else {
        return Ok(None);
    };
    let hold = Hold::new(held, owned.clone(), &names);
    carry_out(place, &hold).await?;
    Ok(Some(hold))
}

/// Why a hold cannot begin, where what the cluster holds could not be read.
pub fn could_not_tell(place: &Place<'_>, database: &str, reason: &str) -> String {
    format!(
        "what cluster {} holds of Postgres database {database} could not be determined, \
         which holding it needs: {reason}",
        place.cluster.name
    )
}

/// Bring a recorded restore about: the database and its roles take their
/// recorded names and are adopted, and the held database's record goes. Where
/// that fails before anything is taken over, it is held again as it was.
///
/// The answer is why the database is not ready, where it was taken over and
/// is not.
// spec: PGDA#held-databases
pub async fn restore(place: &Place<'_>, restore: &Restore) -> Result<Option<String>, NotDone> {
    let reason = match rename(place, &restore.held, Naming::Recorded).await {
        Renamed::Unknown(reason) => return Err(NotDone::Unfinished(reason)),
        Renamed::No(reason) => reason,
        Renamed::Yes => match adopt(place, &restore.held).await {
            Ok(not_ready) => {
                discard(place.db, &restore.held).map_err(NotDone::Unfinished)?;
                return Ok(not_ready);
            }
            Err(reason) => match rename(place, &restore.held, Naming::Held).await {
                Renamed::Yes => reason,
                Renamed::No(undoing) | Renamed::Unknown(undoing) => {
                    return Err(NotDone::Unfinished(format!(
                        "{reason}, and holding it again failed: {undoing}"
                    )));
                }
            },
        },
    };
    let undone = restore.clone();
    match commit(place.db, move |db| held::undo_restore(db, &undone)) {
        Ok(()) => Err(NotDone::Unchanged(reason)),
        Err(e) => Err(NotDone::Unfinished(format!(
            "{reason}, and undoing the restore's record failed: {e}"
        ))),
    }
}

/// Take a database restored to its recorded names over as an adoption does.
/// The answer is why it is not ready, where it is not; an error is that
/// nothing was taken over.
// spec: PGDA#held-databases
async fn adopt(place: &Place<'_>, held: &HeldDatabase) -> Result<Option<String>, String> {
    let (app, database, cipher) = (
        held.app.clone(),
        held.database.clone(),
        Arc::clone(place.cipher),
    );
    let live = place
        .db
        .call(move |db| -> rusqlite::Result<_> {
            let Some(declared) = declarations::recorded_one(db, &app, &database)? else {
                return Ok(None);
            };
            readiness::build(db, &cipher, &app, &database, declared)
        })
        .map_err(|e| format!("reading the database's record: {e}"))?
        .ok_or_else(|| "the database has no recorded names".to_owned())?;
    match readiness::adopt(place.sockets, place.cluster, place.db, &live).await {
        Ok(()) => Ok(None),
        Err(NotAdopted::TakenOver(reason)) => Ok(Some(reason)),
        Err(NotAdopted::Untouched(reason)) => Err(reason),
    }
}

fn discard(db: &DbHandle, held: &HeldDatabase) -> Result<(), String> {
    let id = held.id;
    commit(db, move |db| held::discard(db, id))
        .map_err(|e| format!("discarding the held database's record: {e}"))
}

/// Drop a held database and its roles for good. Every check that can refuse
/// is made before the drop is recorded; from there on it only goes forward.
// spec: PGDA#held-databases
pub async fn drop_held(place: &Place<'_>, held: &HeldDatabase) -> Result<(), NotDone> {
    within("checking the held database's roles", async {
        let admin = connect(place).await?;
        let names = names_on(&admin).await?;
        check_droppable(&admin, &held_roles(held, &names), &held.dbname).await
    })
    .await
    .map_err(NotDone::Unchanged)?;
    let id = held.id;
    commit(place.db, move |db| {
        held::set_state(db, id, State::Held, State::Dropping)
    })
    .map_err(|e| NotDone::Unchanged(format!("recording that the drop has begun: {e}")))?;
    finish_drop(place, held).await.map_err(NotDone::Unfinished)
}

/// The roles of `held` the cluster holds under their held names.
fn held_roles(held: &HeldDatabase, names: &OnCluster) -> Vec<String> {
    held.roles
        .iter()
        .map(|role| role.name.clone())
        .filter(|name| names.roles.contains_key(name))
        .collect()
}

/// Drop whatever is left on the cluster of a held database whose drop has
/// begun, and then its record.
// spec: PGDA#held-databases
async fn finish_drop(place: &Place<'_>, held: &HeldDatabase) -> Result<(), String> {
    within("dropping the held database", async {
        let admin = connect(place).await?;
        admin.drop_database(&held.dbname).await?;
        let roles: Vec<String> = held.roles.iter().map(|role| role.name.clone()).collect();
        admin.drop_roles(&roles).await
    })
    .await?;
    discard(place.db, held)
}

/// What finishing a held database's unfinished work came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    Held,
    /// The hold's database is on the cluster under neither name, so there was
    /// nothing left to hold.
    NothingHeld,
    Restored,
    Dropped,
}

/// Finish the work on `held` that something interrupted. It goes forward
/// whatever it is, and does what is left of it, so that it can be tried again
/// after a failure.
// spec: PGDA#held-databases
pub async fn settle(place: &Place<'_>, held: &HeldDatabase) -> Result<Settled, String> {
    match held.state {
        State::Held => Ok(Settled::Held),
        State::Holding => finish_hold(place, held).await,
        State::Restoring => finish_restore(place, held).await,
        State::Dropping => finish_drop(place, held).await.map(|()| Settled::Dropped),
    }
}

async fn finish_hold(place: &Place<'_>, held: &HeldDatabase) -> Result<Settled, String> {
    let names = on_cluster(place).await?;
    if named(&names, held).is_none() {
        // Somebody dropped the database by hand, and the roles go as those
        // left without a database do.
        let left: Vec<String> = held
            .roles
            .iter()
            .flat_map(|role| [&role.recorded_name, &role.name])
            .filter(|name| names.roles.contains_key(*name))
            .cloned()
            .collect();
        within("dropping the roles left without their database", async {
            let admin = connect(place).await?;
            check_droppable(&admin, &left, &held.dbname).await?;
            admin.drop_roles(&left).await
        })
        .await?;
        discard(place.db, held)?;
        return Ok(Settled::NothingHeld);
    }
    stop_logins(place, held).await?;
    match rename(place, held, Naming::Held).await {
        Renamed::Yes => {}
        Renamed::No(reason) | Renamed::Unknown(reason) => return Err(reason),
    }
    finish(place.db, held).map_err(|e| format!("recording the hold as finished: {e}"))?;
    Ok(Settled::Held)
}

async fn finish_restore(place: &Place<'_>, held: &HeldDatabase) -> Result<Settled, String> {
    let names = on_cluster(place).await?;
    if named(&names, held).is_none() {
        // Somebody dropped the database by hand. The mapping stands, and the
        // readiness pass makes what the definition declares.
        tracing::error!(
            held = %held.id,
            database = %held.who(),
            cluster = %place.cluster.name,
            "the database being restored is no longer on its cluster"
        );
        discard(place.db, held)?;
        return Ok(Settled::Restored);
    }
    match rename(place, held, Naming::Recorded).await {
        Renamed::Yes => {}
        Renamed::No(reason) | Renamed::Unknown(reason) => return Err(reason),
    }
    if readiness::too_old(place.cluster, &declared_of(place, held)?).is_none() {
        adopt(place, held).await?;
    }
    // A cluster older than the definition has since come to need takes nothing
    // over, and the readiness pass says so from here.
    discard(place.db, held)?;
    Ok(Settled::Restored)
}

fn declared_of(place: &Place<'_>, held: &HeldDatabase) -> Result<declarations::Declared, String> {
    let (app, database) = (held.app.clone(), held.database.clone());
    place
        .db
        .call(move |db| declarations::recorded_one(db, &app, &database))
        .map_err(|e| format!("reading the database's record: {e}"))?
        .ok_or_else(|| "nothing is recorded of the database".to_owned())
}

/// Announce that a hold of `held` is finished, and the removal or the change
/// of mapping it was recorded with.
// spec: PGDA#mappings
pub fn announce_held(events: &EventSender, held: &HeldDatabase, actor: Option<Arc<Actor>>) {
    events.postgres_database_held(
        held.id,
        &held.app,
        &held.database,
        &held.cluster,
        &held.cause.to_string(),
        actor.clone(),
    );
    announce_change(events, held, Some(held), actor);
}

/// Announce the removal or the change of mapping `held` was recorded with,
/// `made` being the held database it left.
fn announce_change(
    events: &EventSender,
    held: &HeldDatabase,
    made: Option<&HeldDatabase>,
    actor: Option<Arc<Actor>>,
) {
    let id = made.map(|held| held.id);
    match &held.cause {
        Cause::Unmapping => {
            events.postgres_database_unmapped(&held.app, &held.database, &held.cluster, id, actor)
        }
        Cause::Remapping(to) => events.postgres_database_remapped(
            &held.app,
            &held.database,
            to,
            &held.cluster,
            id,
            actor,
        ),
        Cause::Uninstall | Cause::Deregistration => {}
    }
}

/// Announce what settling `held` came to.
// spec: PGDA#mappings
pub fn announce_settled(
    events: &EventSender,
    held: &HeldDatabase,
    settled: &Settled,
    actor: Option<Arc<Actor>>,
) {
    match settled {
        Settled::Held => announce_held(events, held, actor),
        Settled::NothingHeld => announce_change(events, held, None, actor),
        Settled::Restored => events.postgres_database_mapped(
            &held.app,
            &held.database,
            &held.cluster,
            false,
            Some(held.id),
            actor,
        ),
        Settled::Dropped => events.postgres_held_database_dropped(held.id, actor),
    }
}

/// A Postgres database an uninstall or a deregistration has to deal with, on
/// one cluster.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pending {
    pub cluster: PostgresClusterName,
    pub database: String,
}

/// What an uninstall or a deregistration of `app` has to deal with, by cluster:
/// the databases recorded on one, whether or not the definition still declares
/// them, and those whose hold or restore is unfinished.
// spec: TRD#teardown
// spec: TRD#deregistration
pub fn pending(db: &Db, app: &AppName) -> rusqlite::Result<BTreeSet<Pending>> {
    let mut pending = BTreeSet::new();
    for held in held::unfinished(db)? {
        if held.app == *app && held.state != State::Dropping {
            pending.insert(Pending {
                cluster: held.cluster,
                database: held.database,
            });
        }
    }
    for mapping in mappings::of_app(db, app)? {
        if held::owned(db, app, &mapping.database)?.is_some() {
            pending.insert(Pending {
                cluster: mapping.cluster,
                database: mapping.database,
            });
        }
    }
    Ok(pending)
}

/// Finish the hold or the restore of `app`'s Postgres database `database` that
/// is unfinished on the cluster, if there is one, and announce what it came
/// to.
// spec: PGDA#held-databases
pub async fn settle_unfinished(
    place: &Place<'_>,
    app: &AppName,
    database: &str,
    events: &EventSender,
    actor: Option<Arc<Actor>>,
) -> Result<(), String> {
    let (a, d, c) = (app.clone(), database.to_owned(), place.cluster.name.clone());
    let unfinished = place
        .db
        .call(move |db| held::unfinished_of(db, &a, &d, &c))
        .map_err(|e| format!("reading the held databases: {e}"))?;
    if let Some(held) = unfinished {
        let settled = settle(place, &held).await?;
        announce_settled(events, &held, &settled, actor);
    }
    Ok(())
}

/// Hold `app`'s Postgres database `database` on the cluster for an uninstall
/// or a deregistration, finishing first what is unfinished of it there. The
/// hold is left for the caller to finish; `None` is that nothing needs one.
// spec: TRD#teardown
// spec: TRD#deregistration
pub async fn hold_pending(
    place: &Place<'_>,
    app: &AppName,
    database: &str,
    cause: Cause,
    events: &EventSender,
    actor: Option<Arc<Actor>>,
) -> Result<Option<Hold>, NotDone> {
    settle_unfinished(place, app, database, events, actor)
        .await
        .map_err(NotDone::Unchanged)?;
    let (a, d) = (app.clone(), database.to_owned());
    let owned = place
        .db
        .call(move |db| held::owned(db, &a, &d))
        .map_err(|e| NotDone::Unchanged(format!("reading what is recorded of it: {e}")))?;
    match owned {
        Some(owned) if owned.mapping.cluster == place.cluster.name => {
            hold(place, &owned, cause, held::MappingChange::Keep, |job| {
                place
                    .db
                    .call(move |db| db.atomically(job))
                    .map_err(|e| format!("recording the hold: {e}"))
            })
            .await
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests;
