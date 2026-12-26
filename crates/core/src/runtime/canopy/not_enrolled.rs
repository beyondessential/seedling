//! The fault held against each app that wants something of Canopy, to be
//! reported to it or backed up through it, while the host is not enrolled.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::AppName;

use super::store;
use crate::runtime::{
    backups::declared,
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

/// Fault kind held against an app relying on Canopy, or declaring backups,
/// while the host is not enrolled.
// spec: FLT#app-faults
pub const FAULT_KIND: &str = "canopy_not_enrolled";

const RELYING: &str = "this app relies on Canopy, and the host is not enrolled in Canopy; \
     enrol it with `seedling-ctl canopy enrol` or import a registration with \
     `seedling-ctl canopy import`";

const DECLARING: &str = "this app declares backups, which are taken through Canopy, and the host is \
     not enrolled in Canopy; enrol it with `seedling-ctl canopy enrol` or import a registration \
     with `seedling-ctl canopy import`";

// spec: CNPY#not-enrolled-fault
/// Bring the fault into line with whether the host is enrolled: held against
/// every app relying on Canopy or declaring a backup while it is not, and
/// against none while it is.
///
/// A condition fault, converged against what is stored, so a restart neither
/// loses nor duplicates it. Not to be called while the registration cannot be
/// read, which says neither.
pub fn sync(db: &Db, enrolled: bool) -> rusqlite::Result<()> {
    let scope = FaultScope::Kind(FAULT_KIND.to_owned());
    let mut current = BTreeMap::new();
    if !enrolled {
        let declaring = declared::declaring_apps(db)?
            .into_iter()
            .map(|app| (app, DECLARING));
        let relying = store::list_apps(db)?
            .into_iter()
            .map(|app| (AppName::new_unchecked(&app.app), RELYING));
        for (app, why) in declaring.chain(relying) {
            current.insert(
                FaultKey::app_wide(&app, FAULT_KIND),
                (FaultMeta::default(), why.to_owned()),
            );
        }
    }

    let before: BTreeSet<FaultKey> = faults::list_active_faults_in_scope(db, &scope)?
        .into_iter()
        .map(|f| FaultKey::new(&f.app, f.kind, f.subject))
        .collect();
    faults::sync_faults(db, &scope, &current)?;
    for (key, (_, why)) in current.iter().filter(|(k, _)| !before.contains(k)) {
        tracing::error!(app = %key.app, "{why}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::backup::BackupDef;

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
    fn an_app_declaring_a_backup_is_faulted_once_whether_or_not_it_relies_on_canopy() {
        let db = Db::open_in_memory().unwrap();
        let backups = BTreeMap::from([("media".to_owned(), BackupDef::default())]);
        store::sync_app_type(&db, "both", Some("tamanu-central")).unwrap();
        for app in ["both", "files"] {
            declared::sync(&db, &AppName::new_unchecked(app), &backups).unwrap();
        }
        sync(&db, false).unwrap();
        assert_eq!(active(&db), ["both", "files"]);

        declared::sync(&db, &AppName::new_unchecked("files"), &BTreeMap::new()).unwrap();
        sync(&db, false).unwrap();
        assert_eq!(active(&db), ["both"]);

        sync(&db, true).unwrap();
        assert!(active(&db).is_empty());
    }

    // spec: CNPY#not-enrolled-fault
    #[test]
    fn a_host_with_no_relying_app_has_nothing_to_fault() {
        let db = Db::open_in_memory().unwrap();
        sync(&db, false).unwrap();
        assert!(active(&db).is_empty());
    }
}
