//! The fault held while an enrolled host has gone too long without contact
//! with Canopy.

use std::time::Duration;

use jiff::Timestamp;

use super::seedling_app;
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

/// Fault kind held against `seedling` while Canopy has not been contacted for
/// [`AFTER`].
// spec: FLT#reporting-faults
pub const FAULT_KIND: &str = "canopy_unreachable";

// spec: CNPY#unreachable-fault
/// How long the host may go without contact before it is faulted.
pub const AFTER: Duration = Duration::from_secs(15 * 60);

/// What the time without contact is measured from.
#[derive(Debug, Clone, Copy)]
pub struct Quiet {
    /// When Canopy was last contacted under the registration, on the wall
    /// clock, or `None` when it has not been.
    pub last_contact: Option<Timestamp>,
    /// How long the runtime has run, on the monotonic clock.
    pub since_start: Duration,
    /// How long ago the registration was made, on the monotonic clock, or
    /// `None` when it was made before the runtime started.
    pub since_registration: Option<Duration>,
}

impl Quiet {
    // spec: CNPY#unreachable-fault
    /// How long the host has gone without contact at `now`: since the latest
    /// of the last contact, the runtime's start and the last registration.
    ///
    /// The start and the registration are measured on the monotonic clock, so
    /// a step in the system clock moves neither; only the last contact is a
    /// wall-clock time, being the one that has to survive a restart. A contact
    /// that reads as later than `now` counts as having just happened.
    pub fn quiet_for(&self, now: Timestamp) -> Duration {
        let mut quiet = self.since_start;
        if let Some(since) = self.since_registration {
            quiet = quiet.min(since);
        }
        if let Some(contact) = self.last_contact {
            let since = now.duration_since(contact);
            let since = Duration::try_from(since).unwrap_or(Duration::ZERO);
            quiet = quiet.min(since);
        }
        quiet
    }
}

fn describe(last_contact: Option<Timestamp>) -> String {
    let when = match last_contact {
        Some(at) => format!("since {at}"),
        None => "since the host was enrolled".to_owned(),
    };
    format!("Canopy has not been contacted {when}; check that this host's network can reach Canopy")
}

// spec: CNPY#unreachable-fault
// spec: FLT#reporting-faults
/// Bring the fault into line at `now`, for an enrolled host.
///
/// Latched: it is filed once the host has gone [`AFTER`] without contact, and
/// cleared only by a contact made after it was filed (or by a deregistration,
/// elsewhere). A restart starts the period again but leaves a filed fault
/// alone, since nothing about the restart says Canopy can be reached.
pub fn sync(db: &Db, quiet: &Quiet, now: Timestamp) -> rusqlite::Result<()> {
    let key = FaultKey::app_wide(&seedling_app(), FAULT_KIND);
    let filed = faults::list_active_faults_in_scope(
        db,
        &FaultScope::AppKind(seedling_app(), FAULT_KIND.to_owned()),
    )?;
    match filed.first() {
        Some(fault) => {
            if quiet.last_contact.is_some_and(|c| c > fault.timestamp) {
                faults::clear_fault_by_key(db, &key)?;
                tracing::info!("Canopy has been contacted again");
            }
        }
        None if quiet.quiet_for(now) >= AFTER => {
            let description = describe(quiet.last_contact);
            if faults::file_once(db, &key, &FaultMeta::default(), &description)? {
                tracing::error!("{description}");
            }
        }
        None => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn now() -> Timestamp {
        "2026-06-01T12:00:00Z".parse().unwrap()
    }

    fn ago(d: Duration) -> Timestamp {
        now() - jiff::SignedDuration::try_from(d).unwrap()
    }

    fn active(db: &Db) -> Vec<faults::FaultRecord> {
        faults::list_active_faults_in_scope(db, &FaultScope::Kind(FAULT_KIND.to_owned())).unwrap()
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn the_period_runs_from_the_last_contact() {
        let quiet = Quiet {
            last_contact: Some(ago(16 * MINUTE)),
            since_start: 60 * MINUTE,
            since_registration: Some(60 * MINUTE),
        };
        assert_eq!(quiet.quiet_for(now()), 16 * MINUTE);
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn the_period_runs_from_the_runtime_start() {
        let quiet = Quiet {
            last_contact: Some(ago(600 * MINUTE)),
            since_start: 14 * MINUTE,
            since_registration: None,
        };
        assert!(quiet.quiet_for(now()) < AFTER);
        let quiet = Quiet {
            since_start: 15 * MINUTE,
            ..quiet
        };
        assert_eq!(quiet.quiet_for(now()), AFTER);
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn the_period_runs_from_the_last_registration() {
        let quiet = Quiet {
            last_contact: None,
            since_start: 600 * MINUTE,
            since_registration: Some(3 * MINUTE),
        };
        assert_eq!(quiet.quiet_for(now()), 3 * MINUTE);
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn a_clock_step_does_not_move_the_start_or_the_registration() {
        let quiet = Quiet {
            last_contact: None,
            since_start: 20 * MINUTE,
            since_registration: Some(5 * MINUTE),
        };
        let stepped: Timestamp = "2031-01-01T00:00:00Z".parse().unwrap();
        let back: Timestamp = "2001-01-01T00:00:00Z".parse().unwrap();
        assert_eq!(quiet.quiet_for(stepped), 5 * MINUTE);
        assert_eq!(quiet.quiet_for(back), 5 * MINUTE);
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn a_contact_the_clock_puts_in_the_future_counts_as_just_now() {
        let quiet = Quiet {
            last_contact: Some(now() + jiff::SignedDuration::from_hours(1)),
            since_start: 600 * MINUTE,
            since_registration: None,
        };
        assert_eq!(quiet.quiet_for(now()), Duration::ZERO);
    }

    // spec: CNPY#unreachable-fault
    // spec: FLT#reporting-faults
    #[test]
    fn the_fault_is_filed_after_the_period_and_names_the_last_contact() {
        let db = Db::open_in_memory().unwrap();
        let contact = ago(20 * MINUTE);
        let quiet = Quiet {
            last_contact: Some(contact),
            since_start: 60 * MINUTE,
            since_registration: None,
        };
        sync(&db, &quiet, now()).unwrap();
        let filed = active(&db);
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].app.as_str(), "seedling");
        assert!(filed[0].description.contains(&contact.to_string()));
        assert!(filed[0].description.contains("network"));

        sync(&db, &quiet, now()).unwrap();
        assert_eq!(active(&db).len(), 1, "held, not filed again");
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn a_host_never_contacted_since_enrolment_says_so() {
        let db = Db::open_in_memory().unwrap();
        let quiet = Quiet {
            last_contact: None,
            since_start: 60 * MINUTE,
            since_registration: Some(16 * MINUTE),
        };
        sync(&db, &quiet, now()).unwrap();
        assert!(
            active(&db)[0]
                .description
                .contains("since the host was enrolled")
        );
    }

    // spec: CNPY#unreachable-fault
    #[test]
    fn nothing_is_filed_inside_the_period() {
        let db = Db::open_in_memory().unwrap();
        let quiet = Quiet {
            last_contact: Some(ago(14 * MINUTE)),
            since_start: 60 * MINUTE,
            since_registration: None,
        };
        sync(&db, &quiet, now()).unwrap();
        assert!(active(&db).is_empty());
    }

    // spec: CNPY#unreachable-fault
    // spec: FLT#reporting-faults
    #[test]
    fn a_restart_leaves_the_fault_and_only_a_later_contact_clears_it() {
        let db = Db::open_in_memory().unwrap();
        let contact = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(2);
        let quiet = Quiet {
            last_contact: Some(contact),
            since_start: 60 * MINUTE,
            since_registration: None,
        };
        sync(&db, &quiet, jiff::Timestamp::now()).unwrap();
        assert_eq!(active(&db).len(), 1);

        // A restart: the period starts again from the runtime's start, with
        // the last contact read back from storage.
        let restarted = Quiet {
            since_start: MINUTE,
            ..quiet
        };
        sync(&db, &restarted, jiff::Timestamp::now()).unwrap();
        assert_eq!(active(&db).len(), 1, "a restart does not clear the fault");

        let contacted = Quiet {
            last_contact: Some(jiff::Timestamp::now() + jiff::SignedDuration::from_secs(1)),
            ..restarted
        };
        sync(&db, &contacted, jiff::Timestamp::now()).unwrap();
        assert!(active(&db).is_empty(), "contact clears it");
    }
}
