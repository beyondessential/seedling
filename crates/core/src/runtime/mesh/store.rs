//! What the runtime itself keeps of the host's place in a mesh.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::{
    events::PublishedEvent,
    mesh::{RelaySettings, RelayingParams},
};

use super::control::Taken;
use crate::runtime::{
    db::{Db, from_json, to_json},
    event_history,
};

/// What an operator has set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub description: Option<String>,
    /// The DNS names the host announces.
    pub names: Vec<String>,
    /// The further addresses of each peer, by its node ID.
    pub addresses: BTreeMap<String, Vec<String>>,
    // spec: MRLY#relaying
    pub relaying: RelaySettings,
}

pub fn settings(db: &Db) -> rusqlite::Result<Settings> {
    let (description, names) =
        db.conn
            .query_row("SELECT description, names FROM mesh_settings", [], |r| {
                Ok((r.get(0)?, from_json(1, &r.get::<_, String>(1)?)?))
            })?;
    let relaying = relaying(db)?;
    let addresses = db
        .conn
        .prepare("SELECT node_id, addresses FROM mesh_peer_addresses")?
        .query_map([], |r| {
            Ok((r.get(0)?, from_json(1, &r.get::<_, String>(1)?)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Settings {
        description,
        names,
        addresses,
        relaying,
    })
}

fn relaying(db: &Db) -> rusqlite::Result<RelaySettings> {
    db.conn
        .query_row("SELECT relays, relay_limit FROM mesh_settings", [], |r| {
            Ok(RelaySettings {
                enabled: r.get(0)?,
                limit: r.get::<_, Option<i64>>(1)?.map(i64::cast_unsigned),
            })
        })
}

/// Change what is given of how the host relays, and give all of it as it is
/// then.
// spec: MSHM#setting-how-the-host-relays
pub fn set_relaying(db: &Db, params: RelayingParams) -> rusqlite::Result<RelaySettings> {
    db.atomically(|db| {
        if let Some(enabled) = params.enabled {
            db.conn
                .execute("UPDATE mesh_settings SET relays = ?1", [enabled])?;
        }
        if let Some(limit) = params.limit {
            let limit = limit.map(u64::cast_signed);
            db.conn
                .execute("UPDATE mesh_settings SET relay_limit = ?1", [limit])?;
        }
        relaying(db)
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
        .execute("UPDATE mesh_settings SET names = ?1", [to_json(names)])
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
            [node, &to_json(addresses)],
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

/// The last of the connection log's discards to be recorded.
// spec: MPRC#connection-log-storage
pub fn discards_taken(db: &Db) -> rusqlite::Result<Option<Taken>> {
    db.conn
        .query_row(
            "SELECT discards_series, discards_number FROM mesh_progress
             WHERE discards_series IS NOT NULL AND discards_number IS NOT NULL",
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

pub fn take_discards(db: &Db, taken: Taken) -> rusqlite::Result<()> {
    db.conn
        .execute(
            "UPDATE mesh_progress SET discards_series = ?1, discards_number = ?2",
            params![taken.series.cast_signed(), taken.number.cast_signed()],
        )
        .map(drop)
}

/// Record a report, and the event it is of where it's of one, both or neither.
// spec: MPRC#reports
pub fn record(db: &Db, report: Taken, event: Option<&PublishedEvent>) -> Result<(), String> {
    let take = |db: &Db| {
        db.conn
            .execute(
                "UPDATE mesh_progress SET report_series = ?1, report_number = ?2",
                params![report.series.cast_signed(), report.number.cast_signed()],
            )
            .map(drop)
    };
    match event {
        Some(event) => recorded_with(db, event, take),
        None => take(db).map_err(|e| e.to_string()),
    }
}

/// Record an event together with the change it is of, both or neither.
pub fn recorded_with(
    db: &Db,
    event: &PublishedEvent,
    change: impl FnOnce(&Db) -> rusqlite::Result<()>,
) -> Result<(), String> {
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    event_history::insert(db, event)?;
    change(db).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// Entries of one connection log, as the first and last of each run of
/// numbers.
pub type Held = Vec<(i64, i64)>;

/// Keep which entries of the connection log a successful backup holds, until
/// the mesh process has taken them.
// spec: BKP#connection-log-files
pub fn keep_marks(db: &Db, series: u64, held: &Held) -> rusqlite::Result<()> {
    let mut keep = db.conn.prepare_cached(
        "INSERT INTO mesh_connection_marks (series, first_number, last_number)
         VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?;
    for (first, last) in held {
        keep.execute(params![series.cast_signed(), first, last])?;
    }
    Ok(())
}

/// The marks that the mesh process has yet to take, by the log they are of.
pub fn marks(db: &Db) -> rusqlite::Result<BTreeMap<u64, Held>> {
    let mut marks: BTreeMap<u64, Held> = BTreeMap::new();
    let mut read = db.conn.prepare_cached(
        "SELECT series, first_number, last_number FROM mesh_connection_marks
         ORDER BY series, first_number",
    )?;
    for mark in read.query_map([], |r| Ok((r.get::<_, i64>(0)?, (r.get(1)?, r.get(2)?))))? {
        let (series, held) = mark?;
        marks.entry(series.cast_unsigned()).or_default().push(held);
    }
    Ok(marks)
}

pub fn forget_marks(db: &Db, series: u64, held: &Held) -> rusqlite::Result<()> {
    db.atomically(|db| {
        for (first, last) in held {
            db.conn.execute(
                "DELETE FROM mesh_connection_marks
                 WHERE series = ?1 AND first_number = ?2 AND last_number = ?3",
                params![series.cast_signed(), first, last],
            )?;
        }
        Ok(())
    })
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
            relaying: RelaySettings::default(),
        };
        assert_eq!(settings(&db).unwrap(), set);
        set_description(&db, None).unwrap();
        assert_eq!(settings(&db).unwrap().description, None);
    }

    // spec: MSHM#setting-how-the-host-relays
    #[test]
    fn relaying_changes_only_in_what_is_given() {
        let db = Db::open_in_memory().unwrap();
        let mut held = RelaySettings {
            enabled: true,
            limit: None,
        };
        assert_eq!(settings(&db).unwrap().relaying, held);
        for (enabled, limit) in [
            (None, Some(Some(10_000_000))),
            (Some(false), None),
            (Some(true), None),
            (None, Some(Some(u64::MAX))),
            (Some(false), Some(None)),
        ] {
            held = RelaySettings {
                enabled: enabled.unwrap_or(held.enabled),
                limit: limit.unwrap_or(held.limit),
            };
            let after = set_relaying(&db, RelayingParams { enabled, limit }).unwrap();
            assert_eq!(after, held);
            assert_eq!(settings(&db).unwrap().relaying, held);
        }
    }

    // spec: MSHM#setting-how-the-host-relays
    #[test]
    fn a_host_upgraded_from_before_the_setting_relays_with_no_limit() {
        let db = Db::open_in_memory_before("20261228122621-mesh-relaying").unwrap();
        set_description(&db, Some("Clinic")).unwrap();
        db.finish_migrations().unwrap();
        let held = settings(&db).unwrap();
        assert_eq!(held.description.as_deref(), Some("Clinic"));
        assert_eq!(
            held.relaying,
            RelaySettings {
                enabled: true,
                limit: None,
            }
        );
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
