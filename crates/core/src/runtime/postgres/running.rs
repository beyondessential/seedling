//! What the runtime holds in memory of the Postgres databases on its
//! clusters: how each stood at the last readiness pass, the locks that keep a
//! cluster from changing under a change to it, and the guards that keep a
//! mapping from changing under an instance that is starting.
//!
//! Whoever needs several takes a cluster's lock first, or several clusters' in
//! the order of their names, and a database's guard after them.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;
use seedling_protocol::names::{AppName, PostgresClusterName};
use tokio::sync::{OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use super::readiness::{Standing, Standings};

/// One Postgres database: an app and the database's name in its definition.
pub type DatabaseKey = (AppName, String);

/// The last readiness pass's standings, the clusters' locks and the start
/// guards.
#[derive(Default)]
pub struct Databases {
    standings: Mutex<Standings>,
    /// One lock per cluster, taken across every change to that cluster, so a
    /// check against it and the change the check permits are one step.
    ///
    /// Per cluster rather than host-wide, because a deletion holds its
    /// cluster's lock while it waits up to five minutes for the containers to
    /// stop, and no other cluster waits on that. Whoever waits on a name's
    /// lock must meet whoever holds it, which a lock replaced in the meantime
    /// would not, so a lock is only dropped from the map while nobody holds or
    /// waits on it; see [`Self::cluster_lock`].
    // spec: PGCL#cluster-deletion
    clusters: Mutex<BTreeMap<PostgresClusterName, Arc<tokio::sync::Mutex<()>>>>,
    guards: Mutex<BTreeMap<DatabaseKey, Arc<RwLock<()>>>>,
}

impl Databases {
    /// How `database` stood at the last pass, `None` where no pass has
    /// reached it.
    // spec: PGDA#readiness
    pub fn standing(&self, app: &AppName, database: &str) -> Option<Standing> {
        self.standings
            .lock()
            .get(&(app.clone(), database.to_owned()))
            .cloned()
    }

    /// Take the standings a pass reached.
    ///
    /// A `complete` pass covered every live database, so what it did not reach
    /// is no longer live and no longer stands; one that did not is added to
    /// what stood before, so that a database it could not reach is not
    /// reported from nothing.
    // spec: PGDA#readiness
    pub fn record(&self, covered: Standings, complete: bool) {
        let mut standings = self.standings.lock();
        if complete {
            *standings = covered;
        } else {
            standings.extend(covered);
        }
    }

    /// Forget every standing, as when the clusters cannot be told apart.
    pub fn forget_all(&self) {
        self.standings.lock().clear();
    }

    /// The lock for changes to the cluster `name`, made on first use.
    ///
    /// Every lock in the map that nobody else has a clone of is dropped first,
    /// so the map holds the names in use rather than every name ever asked
    /// about. Whoever holds a lock or waits on one keeps the clone this gave
    /// them meanwhile, and clones are only made here, under the map's lock, so
    /// a lock with no other clone has no holder and no waiter, and none can
    /// appear before it is dropped.
    // spec: PGCL#cluster-deletion
    fn cluster_lock(&self, name: &PostgresClusterName) -> Arc<tokio::sync::Mutex<()>> {
        let mut clusters = self.clusters.lock();
        clusters.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(clusters.entry(name.clone()).or_default())
    }

    /// Hold the cluster `name` against every other change to it until the
    /// guard drops.
    // spec: PGCL#cluster-deletion
    pub async fn hold_cluster(&self, name: &PostgresClusterName) -> OwnedMutexGuard<()> {
        self.cluster_lock(name).lock_owned().await
    }

    /// [`Self::hold_cluster`] where nobody else holds it, and `None` where
    /// somebody does.
    ///
    /// The reconcile loop takes a cluster only so: a deletion holds its
    /// cluster while it waits for the loop to stop the cluster's containers,
    /// and the loop waiting on the deletion would stop both.
    // spec: PGCL#cluster-deletion
    pub fn try_hold_cluster(&self, name: &PostgresClusterName) -> Option<OwnedMutexGuard<()>> {
        self.cluster_lock(name).try_lock_owned().ok()
    }

    /// How many clusters' locks are kept.
    #[cfg(test)]
    pub(crate) fn cluster_locks(&self) -> usize {
        self.clusters.lock().len()
    }

    fn guard(&self, app: &AppName, database: &str) -> Arc<RwLock<()>> {
        let mut guards = self.guards.lock();
        guards.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(
            guards
                .entry((app.clone(), database.to_owned()))
                .or_default(),
        )
    }

    /// Hold `database` against a change of its mapping until the guard drops,
    /// for an instance that mounts it to start under.
    // spec: PGDA#mappings
    pub async fn hold_for_start(&self, app: &AppName, database: &str) -> OwnedRwLockReadGuard<()> {
        self.guard(app, database).read_owned().await
    }

    /// Hold `database`'s mapping for a check and a change that are one step,
    /// against every instance starting that mounts it, until the guard drops.
    // spec: PGDA#mappings
    pub async fn hold_for_change(
        &self,
        app: &AppName,
        database: &str,
    ) -> OwnedRwLockWriteGuard<()> {
        self.guard(app, database).write_owned().await
    }

    /// [`Self::hold_for_change`] where no instance is starting and nobody else
    /// is changing the mapping, and `None` otherwise, for the reconcile loop,
    /// which an instance that is starting may be waiting on.
    // spec: PGDA#mappings
    pub fn try_hold_for_change(
        &self,
        app: &AppName,
        database: &str,
    ) -> Option<OwnedRwLockWriteGuard<()>> {
        self.guard(app, database).try_write_owned().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppName {
        AppName::new("shop").expect("a valid app name")
    }

    // spec: PGCL#cluster-deletion
    #[tokio::test]
    async fn the_cluster_locks_kept_are_those_in_use() {
        let databases = Databases::default();
        let named = |name: &str| PostgresClusterName::new(name).expect("a valid cluster name");
        for name in ["gone-one", "gone-two", "gone-three"] {
            drop(databases.hold_cluster(&named(name)).await);
        }
        // Only the lock last taken is left, and it goes with the next.
        assert_eq!(databases.cluster_locks(), 1);

        // A lock somebody holds is kept, and is the one the next caller meets.
        let main = named("main");
        let _held = databases.hold_cluster(&main).await;
        let other = databases.hold_cluster(&named("other")).await;
        assert_eq!(databases.cluster_locks(), 2);
        drop(other);
        assert!(databases.try_hold_cluster(&main).is_none());
        assert!(databases.try_hold_cluster(&named("other")).is_some());
    }

    // spec: PGDA#mappings
    #[tokio::test]
    async fn a_change_waits_for_an_instance_that_is_starting() {
        let databases = Databases::default();
        let starting = databases.hold_for_start(&app(), "orders").await;

        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            databases.hold_for_change(&app(), "orders"),
        )
        .await;
        assert!(waiting.is_err(), "a change cannot begin while one starts");
        assert!(databases.try_hold_for_change(&app(), "orders").is_none());

        drop(starting);
        let _change = databases.hold_for_change(&app(), "orders").await;
    }

    // spec: PGDA#mappings
    #[tokio::test]
    async fn instances_of_one_database_start_together_and_others_are_not_held() {
        let databases = Databases::default();
        let _one = databases.hold_for_start(&app(), "orders").await;
        let _two = databases.hold_for_start(&app(), "orders").await;
        let _other = databases.hold_for_change(&app(), "audit").await;
    }

    // spec: PGDA#readiness
    #[test]
    fn a_database_a_complete_pass_did_not_reach_no_longer_stands() {
        let databases = Databases::default();
        databases.record(
            Standings::from([((app(), "orders".to_owned()), Standing::Ready)]),
            true,
        );
        assert_eq!(databases.standing(&app(), "orders"), Some(Standing::Ready));
        databases.record(Standings::new(), false);
        assert_eq!(
            databases.standing(&app(), "orders"),
            Some(Standing::Ready),
            "a pass that missed some databases leaves the rest as they stood"
        );
        databases.record(Standings::new(), true);
        assert_eq!(databases.standing(&app(), "orders"), None);
    }
}
