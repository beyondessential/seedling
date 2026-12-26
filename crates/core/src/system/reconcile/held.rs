//! Holding the Postgres databases of apps being uninstalled, and finishing the
//! holds, restores and drops that something interrupted.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use seedling_protocol::names::{AppName, HeldDatabaseId, PostgresClusterName};
use tokio::sync::{OwnedMutexGuard, OwnedRwLockWriteGuard};
use tracing::{error, info};

use super::Reconciler;
use crate::runtime::{
    faults::{self, FaultKey, FaultMeta, FaultScope},
    postgres::{
        clusters::{self, ClusterRecord},
        held::{self, Cause, HeldDatabase, State},
        holding::{self, Pending, Place},
        probe::{self, Reach},
    },
    retry::Backoff,
};

/// The fault held for a Postgres database an uninstall could not hold.
// spec: FLT#app-faults
pub(super) const HOLD_FAULT: &str = "postgres_hold_failed";

/// The fault held against a cluster's key for a held database whose
/// unfinished work keeps failing.
// spec: FLT#app-faults
pub(super) const STALLED_FAULT: &str = "postgres_held_database_stalled";

/// How many consecutive failures of one held database's work are a stall.
///
/// With the back-off below, five of them is about half an hour of failing
/// before an operator is told, as it is for an image's pulls and the
/// catalog's fetches.
// spec: PGDA#held-databases
const STALL_THRESHOLD: u32 = 5;

/// When work on a cluster that failed is tried again: after a delay that
/// starts at one minute and doubles with each failure up to an hour, or as
/// soon as the cluster accepts connections where it did not.
// spec: PGDA#held-databases
#[derive(Debug)]
struct Pace {
    backoff: Backoff,
    due: Instant,
    /// Whether the cluster accepted connections when it was last looked at.
    accepting: bool,
    /// How many attempts have failed in a row.
    failures: u32,
}

impl Pace {
    const FIRST: Duration = Duration::from_secs(60);
    const MAX: Duration = Duration::from_secs(60 * 60);

    /// The pace of work that has not failed, which is due at once.
    fn new(now: Instant) -> Self {
        Self {
            backoff: Backoff::new(Self::FIRST, Self::MAX),
            due: now,
            accepting: true,
            failures: 0,
        }
    }

    /// Whether to try now, given whether the cluster accepts connections.
    fn is_due(&mut self, now: Instant, accepting: bool) -> bool {
        let came_back = accepting && !self.accepting;
        self.accepting = accepting;
        came_back || now >= self.due
    }

    /// Record a failure, and say how many have failed in a row.
    fn failed(&mut self, now: Instant) -> u32 {
        self.due = now + self.backoff.failed();
        self.failures += 1;
        self.failures
    }
}

/// The pace of each piece of work that is being tried again.
#[derive(Debug, Default)]
pub(super) struct Paces {
    uninstalls: HashMap<(AppName, Pending), Pace>,
    unfinished: HashMap<HeldDatabaseId, Pace>,
}

/// A cluster and one of its databases, held against every other change for as
/// long as this lives.
struct Taken {
    cluster: ClusterRecord,
    sockets: PathBuf,
    accepting: bool,
    _cluster: OwnedMutexGuard<()>,
    _database: OwnedRwLockWriteGuard<()>,
}

impl Reconciler {
    fn place<'a>(&'a self, taken: &'a Taken) -> Place<'a> {
        Place {
            cluster: &taken.cluster,
            sockets: &taken.sockets,
            db: &self.db,
            cipher: &self.cipher,
        }
    }

    /// Take `cluster` and `app`'s Postgres database `database` to work on, or
    /// `None` where somebody else has either, or the cluster is gone, which a
    /// later iteration finds out.
    // spec: PGCL#cluster-deletion
    async fn take(
        &self,
        cluster: &PostgresClusterName,
        app: &AppName,
        database: &str,
    ) -> Option<Taken> {
        let databases = &self.driver.postgres_databases;
        let cluster_guard = databases.try_hold_cluster(cluster)?;
        let database_guard = databases.try_hold_for_change(app, database)?;
        let name = cluster.clone();
        let record = match self.db.call(move |db| clusters::get(db, &name)) {
            Ok(record) => record?,
            Err(e) => {
                error!(%cluster, "reading the cluster's record to work on its databases: {e}");
                return None;
            }
        };
        let sockets = self.driver.volume_store.postgres_socket_dir(cluster);
        let accepting = matches!(probe::reach(&sockets).await, Reach::Accepting { .. });
        Some(Taken {
            cluster: record,
            sockets,
            accepting,
            _cluster: cluster_guard,
            _database: database_guard,
        })
    }

    /// Finish the holds, restores and drops that a restart or a lost
    /// connection interrupted, each once its cluster accepts connections.
    ///
    /// One a request is still working on is left to it, as the request holds
    /// the cluster.
    // spec: PGDA#held-databases
    pub(super) async fn settle_held_databases(&mut self) {
        // spec: PGDA#held-databases
        // An uninstalling app's unfinished work is one its uninstall waits
        // on, and `hold_databases_of` is what retries and reports it.
        let uninstalling = match self.db.call(crate::runtime::apps::uninstalling_apps) {
            Ok(apps) => apps,
            Err(e) => {
                error!("reading which apps are being uninstalled: {e}");
                return;
            }
        };
        let waiting = match self.db.call(held::unfinished) {
            Ok(held) => held,
            Err(e) => {
                error!("reading the held databases to finish what is unfinished: {e}");
                return;
            }
        };
        self.paces
            .unfinished
            .retain(|id, _| waiting.iter().any(|held| held.id == *id));
        for seen in waiting {
            if uninstalling.contains(&seen.app) {
                continue;
            }
            let Some(taken) = self.take(&seen.cluster, &seen.app, &seen.database).await else {
                continue;
            };
            let id = seen.id;
            // Read again now that nobody else is working on it.
            let held = match self.db.call(move |db| held::get(db, id)) {
                Ok(Some(held)) if held.state != State::Held => held,
                Ok(_) => continue,
                Err(e) => {
                    error!(%id, "reading a held database's record: {e}");
                    continue;
                }
            };
            let now = Instant::now();
            let pace = self
                .paces
                .unfinished
                .entry(id)
                .or_insert_with(|| Pace::new(now));
            if !pace.is_due(now, taken.accepting) || !taken.accepting {
                continue;
            }
            match holding::settle(&self.place(&taken), &held).await {
                Ok(settled) => {
                    info!(%id, database = %held.who(), cluster = %held.cluster, ?settled, "finished interrupted work on a held database");
                    holding::announce_settled(&self.event_tx, &held, &settled, None);
                    self.paces.unfinished.remove(&id);
                }
                Err(e) => {
                    error!(%id, database = %held.who(), cluster = %held.cluster, "finishing interrupted work on a held database: {e}");
                    let failures = self
                        .paces
                        .unfinished
                        .get_mut(&id)
                        .map_or(0, |pace| pace.failed(Instant::now()));
                    // spec: PGDA#held-databases
                    // A hold an uninstall waits on is left to `HOLD_FAULT`,
                    // which that uninstall files from its first failure.
                    if failures >= STALL_THRESHOLD && !uninstalling.contains(&held.app) {
                        self.stalled(&taken.cluster, &held, failures, &e);
                    }
                }
            }
        }
        self.clear_settled_stalls();
    }

    /// File [`STALLED_FAULT`] for `held`, whose work has failed `failures`
    /// times in a row, `reason` being the latest.
    ///
    /// It is filed against the cluster's key rather than the held database's
    /// app, which the uninstall or deregistration that left the work to
    /// finish may have taken away.
    // spec: FLT#app-faults
    // spec: PGDA#held-databases
    fn stalled(&self, cluster: &ClusterRecord, held: &HeldDatabase, failures: u32, reason: &str) {
        let work = match held.state {
            State::Holding => "holding",
            State::Restoring => "restoring",
            State::Dropping => "dropping",
            State::Held => return,
        };
        let description = format!(
            "{work} the database held as '{}' from Postgres database '{}' of app {}, which the \
             runtime did not record as finished, has failed {failures} times in a row; it goes on \
             trying every hour. Last failure: {reason}",
            held.dbname, held.database, held.app
        );
        let key = FaultKey::new(&cluster.key(), STALLED_FAULT, held.id.to_string());
        let filed = self.db.call(move |db| {
            if !faults::file_once(db, &key, &FaultMeta::default(), &description)? {
                faults::update_description(db, &key, &description)?;
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(e) = filed {
            error!(held = %held.id, "filing {STALLED_FAULT}: {e}");
        }
    }

    /// Clear [`STALLED_FAULT`] for every held database whose work has since
    /// finished, and for every record that is gone, such as one a drop or a
    /// cluster's deletion discarded.
    ///
    /// Read from the records rather than from what this pass did, so that a
    /// fault filed before a restart clears as well.
    // spec: FLT#app-faults
    fn clear_settled_stalls(&self) {
        let unfinished = match self.db.call(held::unfinished) {
            Ok(unfinished) => unfinished,
            // What is unfinished is unknown, so no fault is known to be over.
            Err(e) => {
                error!("reading the held databases to clear {STALLED_FAULT}: {e}");
                return;
            }
        };
        let stalled: std::collections::BTreeSet<String> =
            unfinished.iter().map(|held| held.id.to_string()).collect();
        let scope = FaultScope::Kind(STALLED_FAULT.to_owned());
        let cleared = self.db.call(move |db| {
            for fault in faults::list_active_faults_in_scope(db, &scope)? {
                if !stalled.contains(&fault.subject) {
                    faults::clear_fault(db, &fault.id, &fault.app)?;
                }
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(e) = cleared {
            error!("clearing {STALLED_FAULT}: {e}");
        }
    }

    /// Hold every Postgres database the uninstalling `app` still has on a
    /// cluster, and say whether none is left to hold.
    ///
    /// [`HOLD_FAULT`] is held for each whose hold failed, until it succeeds or
    /// the database is gone with its cluster.
    // spec: TRD#teardown
    // spec: PGDA#held-databases
    pub(super) async fn hold_databases_of(&mut self, app: &AppName) -> bool {
        let Some(pending) = self.pending_holds(app) else {
            return false;
        };
        self.paces
            .uninstalls
            .retain(|(of, one), _| of != app || pending.contains(one));
        for one in pending {
            let Some(taken) = self.take(&one.cluster, app, &one.database).await else {
                continue;
            };
            let now = Instant::now();
            let key = (app.clone(), one);
            let pace = self
                .paces
                .uninstalls
                .entry(key.clone())
                .or_insert_with(|| Pace::new(now));
            if !pace.is_due(now, taken.accepting) {
                continue;
            }
            let (_, one) = &key;
            match self.hold_one(&taken, app, &one.database).await {
                Ok(()) => {
                    self.paces.uninstalls.remove(&key);
                }
                Err(reason) => {
                    if let Some(pace) = self.paces.uninstalls.get_mut(&key) {
                        pace.failed(Instant::now());
                    }
                    self.hold_failed(app, one, &reason);
                }
            }
        }
        let Some(left) = self.pending_holds(app) else {
            return false;
        };
        self.clear_ended_hold_faults(app, &left);
        left.is_empty()
    }

    /// What is left to hold for the uninstall of `app`, `None` where it could
    /// not be read, which holds the uninstall.
    fn pending_holds(&self, app: &AppName) -> Option<std::collections::BTreeSet<Pending>> {
        let name = app.clone();
        match self.db.call(move |db| holding::pending(db, &name)) {
            Ok(pending) => Some(pending),
            Err(e) => {
                error!(%app, "uninstall: could not read the app's Postgres databases; trying again next tick: {e}");
                None
            }
        }
    }

    async fn hold_one(&self, taken: &Taken, app: &AppName, database: &str) -> Result<(), String> {
        let hold = holding::hold_pending(
            &self.place(taken),
            app,
            database,
            Cause::Uninstall,
            &self.event_tx,
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
        if let Some(hold) = hold {
            holding::finish(&self.db, &hold.held)
                .map_err(|e| format!("recording the hold as finished: {e}"))?;
            info!(%app, database, cluster = %taken.cluster.name, id = %hold.held.id, "held a Postgres database for an uninstall");
            holding::announce_held(&self.event_tx, &hold.held, None);
        }
        Ok(())
    }

    fn hold_failed(&self, app: &AppName, one: &Pending, reason: &str) {
        let description = format!(
            "Postgres database '{}' could not be held on cluster {}, which the app's uninstall \
             waits for: {reason}",
            one.database, one.cluster
        );
        error!(%app, "uninstall: {description}");
        let key = FaultKey::new(app, HOLD_FAULT, &one.database);
        let filed = self.db.call(move |db| {
            if !faults::file_once(db, &key, &FaultMeta::default(), &description)? {
                faults::update_description(db, &key, &description)?;
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(e) = filed {
            error!(%app, "filing {HOLD_FAULT}: {e}");
        }
    }

    /// Clear [`HOLD_FAULT`] for each of `app`'s databases that is not among
    /// those `left` to hold.
    // spec: FLT#app-faults
    fn clear_ended_hold_faults(&self, app: &AppName, left: &std::collections::BTreeSet<Pending>) {
        let left: std::collections::BTreeSet<String> =
            left.iter().map(|one| one.database.clone()).collect();
        let scope = FaultScope::AppKind(app.clone(), HOLD_FAULT.to_owned());
        let cleared = self.db.call(move |db| {
            for fault in faults::list_active_faults_in_scope(db, &scope)? {
                if !left.contains(&fault.subject) {
                    faults::clear_fault(db, &fault.id, &fault.app)?;
                }
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(e) = cleared {
            error!(%app, "clearing {HOLD_FAULT}: {e}");
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod rig;
#[cfg(test)]
mod tests;
