//! What the runtime holds in memory of the Postgres databases on its
//! clusters: how each stood at the last readiness pass, and the guards that
//! keep a mapping from changing under an instance that is starting.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;
use seedling_protocol::names::AppName;
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use super::readiness::{Standing, Standings};

/// One Postgres database: an app and the database's name in its definition.
pub type DatabaseKey = (AppName, String);

/// The last readiness pass's standings, and the start guards.
#[derive(Default)]
pub struct Databases {
    standings: Mutex<Standings>,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppName {
        AppName::new("shop").expect("a valid app name")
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
