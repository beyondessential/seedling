//! The fault held against each app relying on Canopy while the host is not
//! enrolled.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::AppName;

use super::store;
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

/// Fault kind held against an app relying on Canopy while the host is not
/// enrolled.
// spec: FLT#app-faults
pub const FAULT_KIND: &str = "canopy_not_enrolled";

const DESCRIPTION: &str = "this app relies on Canopy, and the host is not enrolled in Canopy; \
     enrol it with `seedling-ctl canopy enrol` or import a registration with \
     `seedling-ctl canopy import`";

// spec: CNPY#not-enrolled-fault
/// Bring the fault into line with whether the host is enrolled: held against
/// every app relying on Canopy while it is not, and against none while it is.
///
/// A condition fault, converged against what is stored, so a restart neither
/// loses nor duplicates it. Not to be called while the registration cannot be
/// read, which says neither.
pub fn sync(db: &Db, enrolled: bool) -> rusqlite::Result<()> {
    let scope = FaultScope::Kind(FAULT_KIND.to_owned());
    let mut current = BTreeMap::new();
    if !enrolled {
        for app in store::list_apps(db)? {
            current.insert(
                FaultKey::app_wide(&AppName::new_unchecked(&app.app), FAULT_KIND),
                (FaultMeta::default(), DESCRIPTION.to_owned()),
            );
        }
    }

    let before: BTreeSet<FaultKey> = faults::list_active_faults_in_scope(db, &scope)?
        .into_iter()
        .map(|f| FaultKey::new(&f.app, f.kind, f.subject))
        .collect();
    faults::sync_faults(db, &scope, &current)?;
    for key in current.keys().filter(|k| !before.contains(k)) {
        tracing::error!(app = %key.app, "{DESCRIPTION}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(db: &Db) -> Vec<String> {
        faults::list_active_faults_in_scope(db, &FaultScope::Kind(FAULT_KIND.to_owned()))
            .unwrap()
            .into_iter()
            .map(|f| f.app.to_string())
            .collect()
    }

    // spec: CNPY#not-enrolled-fault
    #[test]
    fn each_relying_app_is_faulted_while_not_enrolled_and_none_once_enrolled() {
        let db = Db::open_in_memory().unwrap();
        store::sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        store::sync_app_type(&db, "facility", Some("tamanu-facility")).unwrap();

        sync(&db, false).unwrap();
        assert_eq!(active(&db), ["central", "facility"]);

        sync(&db, false).unwrap();
        assert_eq!(active(&db).len(), 2, "held, not filed again");

        sync(&db, true).unwrap();
        assert!(active(&db).is_empty());
    }

    // spec: CNPY#not-enrolled-fault
    // spec: FLT#app-faults
    #[test]
    fn an_app_that_stops_relying_on_canopy_loses_its_fault() {
        let db = Db::open_in_memory().unwrap();
        store::sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        store::sync_app_type(&db, "plain", Some("tamanu-central")).unwrap();
        sync(&db, false).unwrap();

        store::sync_app_type(&db, "plain", None).unwrap();
        sync(&db, false).unwrap();
        assert_eq!(active(&db), ["central"]);
    }

    // spec: CNPY#not-enrolled-fault
    #[test]
    fn a_host_with_no_relying_app_has_nothing_to_fault() {
        let db = Db::open_in_memory().unwrap();
        sync(&db, false).unwrap();
        assert!(active(&db).is_empty());
    }
}
