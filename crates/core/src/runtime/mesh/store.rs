//! What the runtime itself keeps of the host's place in a mesh.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension as _, params, types::Type};
use seedling_protocol::events::PublishedEvent;
use serde::de::DeserializeOwned;

use super::control::Taken;
use crate::runtime::{db::Db, event_history};

/// What an operator has set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub description: Option<String>,
    /// The DNS names the host announces.
    pub names: Vec<String>,
    /// The further addresses of each peer, by its node ID.
    pub addresses: BTreeMap<String, Vec<String>>,
}

fn list<T: DeserializeOwned>(column: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e)))
}

fn json(of: &[String]) -> String {
    serde_json::to_string(of).expect("text serialises")
}

pub fn settings(db: &Db) -> rusqlite::Result<Settings> {
    let (description, names) =
        db.conn
            .query_row("SELECT description, names FROM mesh_settings", [], |r| {
                Ok((r.get(0)?, list(1, &r.get::<_, String>(1)?)?))
            })?;
    let addresses = db
        .conn
        .prepare("SELECT node_id, addresses FROM mesh_peer_addresses")?
        .query_map([], |r| Ok((r.get(0)?, list(1, &r.get::<_, String>(1)?)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Settings {
        description,
        names,
        addresses,
    })
}

// spec: MSHM#setting-the-description
pub fn set_description(db: &Db, description: Option<&str>) -> rusqlite::Result<()> {
    db.conn
        .execute("UPDATE mesh_settings SET description = ?1", [description])
        .map(drop)
}

// spec: MSHM#setting-the-names-the-host-announces
pub fn set_names(db: &Db, names: &[String]) -> rusqlite::Result<()> {
    db.conn
        .execute("UPDATE mesh_settings SET names = ?1", [json(names)])
        .map(drop)
}

// spec: MSHM#setting-a-peers-addresses
pub fn set_addresses(db: &Db, node: &str, addresses: &[String]) -> rusqlite::Result<()> {
    if addresses.is_empty() {
        return db
            .conn
            .execute("DELETE FROM mesh_peer_addresses WHERE node_id = ?1", [node])
            .map(drop);
    }
    db.conn
        .execute(
            "INSERT INTO mesh_peer_addresses (node_id, addresses) VALUES (?1, ?2)
             ON CONFLICT (node_id) DO UPDATE SET addresses = excluded.addresses",
            [node, &json(addresses)],
        )
        .map(drop)
}

// spec: MPRC#unreadable-state
pub fn begun(db: &Db) -> rusqlite::Result<bool> {
    db.conn
        .query_row("SELECT begun FROM mesh_progress", [], |r| r.get(0))
}

// spec: MPRC#unreadable-state
pub fn note_begun(db: &Db) -> rusqlite::Result<()> {
    db.conn
        .execute("UPDATE mesh_progress SET begun = 1", [])
        .map(drop)
}

/// The last report recorded.
// spec: MPRC#reports
pub fn taken(db: &Db) -> rusqlite::Result<Option<Taken>> {
    db.conn
        .query_row(
            "SELECT report_series, report_number FROM mesh_progress
             WHERE report_series IS NOT NULL AND report_number IS NOT NULL",
            [],
            |r| {
                Ok(Taken {
                    series: r.get::<_, i64>(0)?.cast_unsigned(),
                    number: r.get::<_, i64>(1)?.cast_unsigned(),
                })
            },
        )
        .optional()
}

/// Record a report, and the event it is of where it's of one, both or neither.
// spec: MPRC#reports
pub fn record(db: &Db, report: Taken, event: Option<&PublishedEvent>) -> Result<(), String> {
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if let Some(event) = event {
        event_history::insert(db, event)?;
    }
    tx.execute(
        "UPDATE mesh_progress SET report_series = ?1, report_number = ?2",
        params![report.series.cast_signed(), report.number.cast_signed()],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_set_is_read_back() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(settings(&db).unwrap(), Settings::default());
        set_description(&db, Some("Clinic")).unwrap();
        set_names(&db, &["clinic.example".into()]).unwrap();
        set_addresses(&db, "n1", &["192.0.2.1".into()]).unwrap();
        set_addresses(&db, "n1", &["192.0.2.2".into()]).unwrap();
        set_addresses(&db, "n2", &["192.0.2.3".into()]).unwrap();
        set_addresses(&db, "n2", &[]).unwrap();
        let set = Settings {
            description: Some("Clinic".into()),
            names: vec!["clinic.example".into()],
            addresses: BTreeMap::from([("n1".into(), vec!["192.0.2.2".into()])]),
        };
        assert_eq!(settings(&db).unwrap(), set);
        set_description(&db, None).unwrap();
        assert_eq!(settings(&db).unwrap().description, None);
    }

    // spec: MPRC#reports
    #[test]
    fn a_series_of_any_number_is_remembered() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(taken(&db).unwrap(), None);
        let last = Taken {
            series: u64::MAX - 3,
            number: 7,
        };
        record(&db, last, None).unwrap();
        assert_eq!(taken(&db).unwrap(), Some(last));
        assert!(!begun(&db).unwrap());
        note_begun(&db).unwrap();
        assert!(begun(&db).unwrap());
    }
}
