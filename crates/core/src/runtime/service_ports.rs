//! The ports the runtime assigns to services whose scripts give them none.
//!
//! An app's workloads are configured with these numbers, so a named service
//! keeps the one it was first given: an evaluation proposes a port for a
//! service it meets without one, and the commit that adopts the evaluation
//! records it.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

use seedling_protocol::names::AppName;

use crate::runtime::{db::Db, identity::InstanceId};

/// The ports assigned to services.
// spec: SVC#assigned-ports
pub const ASSIGNED: RangeInclusive<u16> = 49152..=65535;

/// Where the search for an anonymous service's port starts, at the earliest.
///
/// A named service takes the lowest port free, so its ports stay clear of
/// these. A port recorded while an operation runs would otherwise be able to
/// move an anonymous service of the operation when it is resumed.
// spec: SVC#assigned-ports
const ANONYMOUS_FROM: u16 = 57344;

/// No port is left to assign.
// spec: SVC#assigned-ports
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoPortLeft;

impl std::fmt::Display for NoPortLeft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "every port from {} to {} is already assigned to a service of the app",
            ASSIGNED.start(),
            ASSIGNED.end()
        )
    }
}

/// The ports one evaluation of an app assigns.
#[derive(Debug, Default)]
pub struct Ports {
    /// The ports recorded for the app's services, whether or not its
    /// definition still declares them.
    recorded: BTreeMap<String, u16>,
    proposed: RefCell<BTreeMap<String, u16>>,
    anonymous: RefCell<BTreeSet<u16>>,
}

impl Ports {
    pub fn new(recorded: BTreeMap<String, u16>) -> Self {
        Self {
            recorded,
            ..Self::default()
        }
    }

    /// The port of the named service: the one recorded for it, the one
    /// already proposed for it in this evaluation, or a fresh proposal.
    // spec: SVC#assigned-ports
    pub fn named(&self, service: &str) -> Result<u16, NoPortLeft> {
        let held = self
            .recorded
            .get(service)
            .copied()
            .or_else(|| self.proposed.borrow().get(service).copied());
        if let Some(port) = held {
            return Ok(port);
        }
        let taken = self.taken();
        let port = ASSIGNED
            .clone()
            .find(|port| !taken.contains(port))
            .ok_or(NoPortLeft)?;
        self.proposed.borrow_mut().insert(service.to_owned(), port);
        Ok(port)
    }

    /// The port of the anonymous service `id` identifies, derived from its
    /// identity, which a resumed operation gives it again.
    // spec: SVC#assigned-ports
    pub fn anonymous(&self, id: InstanceId) -> Result<u16, NoPortLeft> {
        let taken = self.taken();
        let upper = ANONYMOUS_FROM..=*ASSIGNED.end();
        let offset = (id.0.as_u128() % upper.len() as u128) as u16;
        let start = ANONYMOUS_FROM + offset;
        let port = (start..=*ASSIGNED.end())
            .chain(ANONYMOUS_FROM..start)
            .chain(*ASSIGNED.start()..ANONYMOUS_FROM)
            .find(|port| !taken.contains(port))
            .ok_or(NoPortLeft)?;
        self.anonymous.borrow_mut().insert(port);
        Ok(port)
    }

    fn taken(&self) -> BTreeSet<u16> {
        self.recorded
            .values()
            .chain(self.proposed.borrow().values())
            .chain(self.anonymous.borrow().iter())
            .copied()
            .collect()
    }

    pub fn held(&self) -> Held {
        Held {
            recorded: self.recorded.clone(),
            proposed: self.proposed.borrow().clone(),
        }
    }
}

/// What one evaluation held of its app's assigned ports: those recorded when
/// it ran, and those it proposed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    recorded: BTreeMap<String, u16>,
    proposed: BTreeMap<String, u16>,
}

impl Held {
    /// What the evaluation proposed, for the commit that adopts it to record.
    pub fn proposals(&self) -> &BTreeMap<String, u16> {
        &self.proposed
    }

    /// Every port the evaluation held, proposals included.
    pub fn all(&self) -> BTreeMap<String, u16> {
        let mut all = self.recorded.clone();
        all.extend(self.proposed.clone());
        all
    }
}

/// Every port recorded for `app`'s services.
// spec: SVC#assigned-ports
pub fn recorded(db: &Db, app: &AppName) -> rusqlite::Result<BTreeMap<String, u16>> {
    db.conn
        .prepare("SELECT service, port FROM service_ports WHERE app = ?1")?
        .query_map([app], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Record `proposals` for `app`, in the caller's transaction. `Ok(Some(_))`
/// names a service whose proposal another evaluation of the app got ahead of.
// spec: SVC#assigned-ports
pub fn record(
    db: &Db,
    app: &AppName,
    proposals: &BTreeMap<String, u16>,
) -> rusqlite::Result<Option<String>> {
    for (service, port) in proposals {
        let inserted = db.conn.execute(
            "INSERT INTO service_ports (app, service, port) VALUES (?1, ?2, ?3)",
            rusqlite::params![app, service, port],
        );
        match inserted {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Ok(Some(service.clone()));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Discard every port recorded for `app`.
// spec: SVC#assigned-ports
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.conn
        .execute("DELETE FROM service_ports WHERE app = ?1", [app])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: SVC#assigned-ports
    #[test]
    fn a_named_service_keeps_its_recorded_port_and_others_step_past_it() {
        let ports = Ports::new(BTreeMap::from([("old".to_owned(), 49152)]));
        assert_eq!(ports.named("new"), Ok(49153));
        assert_eq!(ports.named("old"), Ok(49152));
        assert_eq!(
            ports.named("new"),
            Ok(49153),
            "the same within an evaluation"
        );
        let held = ports.held();
        assert_eq!(
            held.proposals(),
            &BTreeMap::from([("new".to_owned(), 49153)])
        );
        assert_eq!(held.all().len(), 2);
    }

    // spec: SVC#assigned-ports
    #[test]
    fn an_anonymous_services_port_is_repeated_and_free() {
        let id = InstanceId(uuid::Uuid::from_u128(12345));
        let first = Ports::default().anonymous(id).unwrap();
        assert!(ASSIGNED.contains(&first));

        let more_recorded = Ports::new(BTreeMap::from([("late".to_owned(), 49152)]));
        assert_eq!(more_recorded.anonymous(id), Ok(first));

        let taken = Ports::new(BTreeMap::from([("taken".to_owned(), first)]));
        let other = taken.anonymous(id).unwrap();
        assert_ne!(other, first);
        assert_ne!(taken.anonymous(id), Ok(other), "nor one given to another");
    }

    // spec: SVC#assigned-ports
    #[test]
    fn running_out_of_ports_is_refused() {
        let ports = Ports::new(ASSIGNED.map(|p| (format!("s{p}"), p)).collect());
        assert_eq!(ports.named("one-more"), Err(NoPortLeft));
        assert_eq!(
            ports.anonymous(InstanceId(uuid::Uuid::nil())),
            Err(NoPortLeft)
        );
    }

    // spec: SVC#assigned-ports
    #[test]
    fn a_port_another_evaluation_recorded_first_is_reported() {
        let db = Db::open_in_memory().unwrap();
        let app = AppName::new("shop").unwrap();
        let web = BTreeMap::from([("web".to_owned(), 49152)]);
        assert_eq!(record(&db, &app, &web).unwrap(), None);
        assert_eq!(recorded(&db, &app).unwrap(), web);

        let same_port = BTreeMap::from([("api".to_owned(), 49152)]);
        assert_eq!(
            record(&db, &app, &same_port).unwrap(),
            Some("api".to_owned())
        );
        let other = AppName::new("other").unwrap();
        assert_eq!(record(&db, &other, &same_port).unwrap(), None);

        delete_app(&db, &app).unwrap();
        assert!(recorded(&db, &app).unwrap().is_empty());
        assert_eq!(recorded(&db, &other).unwrap(), same_port);
    }
}
