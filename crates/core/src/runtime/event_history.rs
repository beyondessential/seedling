//! The events the host has published, kept for clients to read back.
//!
//! Events are recorded by a task of their own, subscribed to the event feed as
//! the audit log is. Recording cannot be part of publishing: faults are filed,
//! and so publish events, on the database thread itself.

use rusqlite::{OptionalExtension as _, params, params_from_iter, types::Value as SqlValue};
use seedling_protocol::{
    event_history::RecordedActor,
    events::{EventReceiver, OiEvent, PublishedEvent},
    names::AppName,
};
use serde_json::Value;
use tokio::{
    sync::broadcast::error::{RecvError, TryRecvError},
    task::JoinHandle,
};
use tracing::{error, warn};

use crate::runtime::{
    db::{Db, DbHandle},
    faults,
};

/// The type of the event that marks where events are missing.
// spec: EVT#gaps
pub const GAP: &str = "EventsDropped";

/// The most events recorded in one transaction.
const RECORD_BATCH: usize = 256;

/// The most rows one step of a listing reads, so that the database thread is
/// never held for as long as a whole history takes to read.
pub const SCAN_BATCH: usize = 2000;

/// The most rows one step of a collection deletes, for the same reason.
pub const DELETE_BATCH: usize = 10_000;

/// The most types a listing reads by the type index rather than by identifier.
const MAX_TYPE_DRIVERS: usize = 8;

/// The greatest identifier in the event history, or 0 where it is empty.
// spec: EVT#event-objects
pub fn last_id(db: &Db) -> rusqlite::Result<u64> {
    db.conn.query_row(
        "SELECT COALESCE(MAX(event_id), 0) FROM event_history",
        [],
        |r| stored_id(r, 0),
    )
}

/// An identifier as the database holds it. Identifiers are assigned below the
/// limit of a signed integer.
fn stored_id(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let id: i64 = row.get(column)?;
    u64::try_from(id).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, id))
}

/// One row of the event history, taken from an event already masked.
struct Row {
    event_id: u64,
    event: Value,
}

impl Row {
    /// The mark of `skipped` events that went unrecorded before `next`, at the
    /// time `next` occurred so that a listing by time holds the two together.
    // spec: HIST#published-events
    fn gap(next: &Self, skipped: Option<u64>) -> Self {
        // The events skipped had identifiers between the last one recorded and
        // this one, so the one before this one's is not taken.
        let event_id = next.event_id - 1;
        let mut event = serde_json::to_value(PublishedEvent {
            event_id,
            recorded: false,
            event: OiEvent::events_dropped(skipped),
        })
        .expect("EventsDropped serialises");
        event["timestamp"] = next.event["timestamp"].clone();
        Self { event_id, event }
    }

    fn insert(&self, db: &Db) -> Result<(), String> {
        let text = |value: &Value, member: &str| {
            value.get(member).and_then(Value::as_str).map(str::to_owned)
        };
        let event_id =
            i64::try_from(self.event_id).map_err(|_| "the event's identifier is too great")?;
        let occurred_at = text(&self.event, "timestamp")
            .and_then(|t| t.parse::<jiff::Timestamp>().ok())
            .ok_or("the event carries no timestamp")?
            .as_microsecond();
        let event_type = text(&self.event, "type").ok_or("the event carries no type")?;
        let actor = self.event.get("actor").unwrap_or(&Value::Null);
        db.conn
            .prepare_cached(
                "INSERT INTO event_history
                     (event_id, occurred_at, type, app,
                      actor_kind, actor_id, actor_display, event)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .and_then(|mut stmt| {
                stmt.execute(params![
                    event_id,
                    occurred_at,
                    event_type,
                    text(&self.event, "app"),
                    text(actor, "kind"),
                    text(actor, "id"),
                    text(actor, "display"),
                    self.event.to_string(),
                ])
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

/// The events published since the last one recorded that went unrecorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missed {
    None,
    Events(u64),
    /// An earlier run of the daemon left off without recording events, and did
    /// not say how many.
    Unknown,
}

impl Missed {
    fn add(self, n: u64) -> Self {
        match self {
            Self::None => Self::Events(n),
            Self::Events(m) => Self::Events(m + n),
            Self::Unknown => Self::Unknown,
        }
    }

    fn known(self) -> Option<u64> {
        match self {
            Self::None => Some(0),
            Self::Events(n) => Some(n),
            Self::Unknown => None,
        }
    }
}

/// Records events, and what the runtime knows of its failing to.
// spec: HIST#published-events
struct Recorder {
    missed: Missed,
    /// Whether `event_history_unavailable` may be filed and so may need
    /// clearing. Unknown after a restart, so the first event recorded clears
    /// it.
    fault_may_be_active: bool,
}

/// An event to record.
struct Entry {
    event_id: u64,
    /// Whether it's in the event history already.
    recorded: bool,
    /// The event, or why it cannot be recorded.
    event: Result<Value, String>,
}

/// Put one event in the event history, for whoever has to have it there before
/// it's published.
// spec: HIST#published-events
pub fn insert(db: &Db, event: &PublishedEvent) -> Result<(), String> {
    let row = Row {
        event_id: event.event_id,
        event: serde_json::to_value(event).map_err(|e| e.to_string())?,
    };
    row.insert(db)
}

impl Recorder {
    fn fault_key() -> faults::FaultKey {
        faults::FaultKey::app_wide(
            &AppName::new_unchecked("seedling"),
            "event_history_unavailable",
        )
    }

    /// A recorder that takes up from an earlier run: a fault that run left
    /// active says that events went unrecorded after the last one that was.
    fn new(db: &DbHandle) -> Self {
        let left_off = db.call(|db| {
            faults::list_active_faults(db, Some(&AppName::new_unchecked("seedling")))
                .map(|active| active.iter().any(|f| f.kind == Self::fault_key().kind))
        });
        let missed = match left_off {
            Ok(false) => Missed::None,
            Ok(true) => Missed::Unknown,
            Err(e) => {
                warn!("cannot read whether the event history was left incomplete: {e}");
                Missed::Unknown
            }
        };
        Self {
            missed,
            fault_may_be_active: true,
        }
    }

    /// Record `entries`, oldest first, marking before each event recorded the
    /// gap left by any that were not.
    // spec: HIST#published-events
    fn record(&mut self, entries: Vec<Entry>, db: &DbHandle) {
        let before = self.missed;
        let count = entries.len() as u64;
        let mut missed = before;
        let mut why = None;
        let mut rows = Vec::with_capacity(entries.len());
        for Entry {
            event_id,
            recorded,
            event,
        } in entries
        {
            match event {
                Ok(event) => {
                    let row = Row { event_id, event };
                    if missed != Missed::None {
                        rows.push(Row::gap(&row, missed.known()));
                    }
                    if !recorded {
                        rows.push(row);
                    }
                    missed = Missed::None;
                }
                Err(e) => {
                    error!(
                        event_id,
                        "an event cannot be recorded in the event history: {e}"
                    );
                    missed = missed.add(1);
                    why = Some(e);
                }
            }
        }

        let written = db.call(move |db| {
            let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
            for row in &rows {
                row.insert(db)?;
            }
            tx.commit().map_err(|e| e.to_string())
        });
        match written {
            Ok(()) => self.missed = missed,
            Err(e) => {
                error!("cannot write the event history: {e}");
                self.missed = before.add(count);
                why = Some(e);
            }
        }
        match (self.missed, why) {
            (Missed::None, _) => self.recovered(db),
            (_, Some(why)) => self.failed(&why, db),
            // Nothing was recorded or lost: there were no entries.
            (_, None) => {}
        }
    }

    /// Note `n` events the feed dropped before they could be recorded.
    // spec: HIST#published-events
    fn lagged(&mut self, n: u64, db: &DbHandle) {
        error!(dropped = n, "the event history fell behind the event feed");
        self.missed = self.missed.add(n);
        self.failed("it fell behind the event feed", db);
    }

    fn recovered(&mut self, db: &DbHandle) {
        if !std::mem::take(&mut self.fault_may_be_active) {
            return;
        }
        let cleared = db.call(|db| faults::clear_fault_by_key(db, &Self::fault_key()));
        if let Err(e) = cleared {
            error!("cannot clear event_history_unavailable: {e}");
            self.fault_may_be_active = true;
        }
    }

    // spec: FLT#reporting-faults
    fn failed(&mut self, why: &str, db: &DbHandle) {
        self.fault_may_be_active = true;
        let missed = match self.missed.known() {
            Some(n) => format!("{n} events have"),
            None => "an unknown number of events has".to_owned(),
        };
        let description = format!(
            "events cannot be recorded in the event history: {why}; {missed} gone unrecorded while this fault was active"
        );
        db.call(move |db| {
            let key = Self::fault_key();
            match faults::file_once(db, &key, &faults::FaultMeta::default(), &description) {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(e) = faults::update_description(db, &key, &description) {
                        error!("cannot update event_history_unavailable: {e}");
                    }
                }
                Err(e) => error!("cannot file event_history_unavailable: {e}"),
            }
        });
    }
}

/// Record each event from `rx` in the event history as `entry` makes it.
// spec: HIST#published-events
pub fn spawn_recorder(
    mut rx: EventReceiver,
    db: DbHandle,
    mut entry: impl FnMut(&PublishedEvent) -> Result<Value, String> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut recorder = Recorder::new(&db);
        loop {
            let first = match rx.recv_published().await {
                Ok(event) => event,
                Err(RecvError::Lagged(n)) => {
                    recorder.lagged(n, &db);
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            let mut entry = |published: &PublishedEvent| Entry {
                event_id: published.event_id,
                recorded: published.recorded,
                event: entry(published),
            };
            // Whatever else has arrived goes in the same transaction.
            let mut entries = vec![entry(&first)];
            let mut dropped = None;
            while entries.len() < RECORD_BATCH {
                match rx.try_recv_published() {
                    Ok(event) => entries.push(entry(&event)),
                    Err(TryRecvError::Lagged(n)) => {
                        dropped = Some(n);
                        break;
                    }
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            recorder.record(entries, &db);
            if let Some(n) = dropped {
                recorder.lagged(n, &db);
            }
        }
    })
}

/// The conditions of a listing that a row's own columns answer.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Microseconds since the Unix epoch.
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub types: Option<Vec<String>>,
    pub app: Option<String>,
    /// The actor's kind and id.
    pub actor: Option<(String, String)>,
}

/// What one step of a listing read.
#[derive(Debug)]
pub struct Scan {
    /// The events that meet the filter, most recent first, each with its
    /// identifier.
    pub events: Vec<(u64, String)>,
    /// Where the next step goes on from, or `None` once nothing older is left.
    pub next: Option<u64>,
}

/// One condition whose rows an index gives in order of identifier.
struct Driver {
    condition: &'static str,
    values: Vec<SqlValue>,
}

impl Filter {
    /// The rows that can meet the filter, by the narrowest index there is for
    /// it, with every gap marker, which meets any of these conditions.
    ///
    /// Past [`MAX_TYPE_DRIVERS`] types the scan goes by identifier instead,
    /// leaving the types to the filter: a condition for each of them reads
    /// its own batch of the type index, and a listing of most of the types
    /// there are would read far more of that index than the rows it returns.
    // spec: EVT#event-history
    fn drivers(&self) -> Vec<Driver> {
        let of_type = |t: &str| Driver {
            condition: "type = ?",
            values: vec![t.to_owned().into()],
        };
        let mut drivers = if let Some(app) = &self.app {
            vec![Driver {
                condition: "app = ?",
                values: vec![app.clone().into()],
            }]
        } else if let Some((kind, id)) = &self.actor {
            vec![Driver {
                condition: "actor_kind = ? AND actor_id = ?",
                values: vec![kind.clone().into(), id.clone().into()],
            }]
        } else if let Some(types) = &self.types
            && types.len() <= MAX_TYPE_DRIVERS
        {
            types
                .iter()
                .filter(|t| *t != GAP)
                .map(|t| of_type(t))
                .collect()
        } else {
            return vec![Driver {
                condition: "TRUE",
                values: Vec::new(),
            }];
        };
        drivers.push(of_type(GAP));
        drivers
    }

    fn admits(&self, row: &rusqlite::Row<'_>) -> rusqlite::Result<bool> {
        let occurred_at: i64 = row.get("occurred_at")?;
        if self.from.is_some_and(|from| occurred_at < from)
            || self.to.is_some_and(|to| occurred_at >= to)
        {
            return Ok(false);
        }
        let event_type: String = row.get("type")?;
        if event_type == GAP {
            return Ok(true);
        }
        if self
            .types
            .as_ref()
            .is_some_and(|types| !types.contains(&event_type))
        {
            return Ok(false);
        }
        if self.app.is_some() && row.get::<_, Option<String>>("app")? != self.app {
            return Ok(false);
        }
        if let Some((kind, id)) = &self.actor {
            return Ok(
                row.get::<_, Option<String>>("actor_kind")?.as_ref() == Some(kind)
                    && row.get::<_, Option<String>>("actor_id")?.as_ref() == Some(id),
            );
        }
        Ok(true)
    }
}

/// Read the next events that meet `filter` among those whose identifier is
/// less than `before`, stopping once `want` have been found or `batch` looked
/// at.
// spec: EVT#event-history
pub fn scan(
    db: &Db,
    filter: &Filter,
    before: Option<u64>,
    batch: usize,
    want: usize,
) -> rusqlite::Result<Scan> {
    // Bound parameters are signed, and no identifier reaches their limit.
    let before = before.map_or(i64::MAX, |b| i64::try_from(b).unwrap_or(i64::MAX));
    // An event's identifier is never less than when it occurred, but for a gap
    // marker's, which is one less than that of the event it comes before.
    let after = filter.from.unwrap_or(0).saturating_sub(1);
    let limit = i64::try_from(batch).unwrap_or(i64::MAX);

    let mut selects = Vec::new();
    let mut values: Vec<SqlValue> = Vec::new();
    for driver in filter.drivers() {
        selects.push(format!(
            "SELECT * FROM (SELECT event_id FROM event_history
             WHERE {} AND event_id < ? AND event_id >= ?
             ORDER BY event_id DESC LIMIT ?)",
            driver.condition
        ));
        values.extend(driver.values);
        values.extend([before.into(), after.into(), limit.into()]);
    }
    values.push(limit.into());
    let sql = format!(
        "SELECT event_id, occurred_at, type, app, actor_kind, actor_id, event
         FROM event_history
         WHERE event_id IN ({})
         ORDER BY event_id DESC LIMIT ?",
        selects.join(" UNION ALL ")
    );

    let mut stmt = db.conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(params_from_iter(values))?;
    let mut events = Vec::new();
    let mut read = 0;
    let mut last = None;
    while events.len() < want
        && let Some(row) = rows.next()?
    {
        read += 1;
        let event_id = stored_id(row, 0)?;
        last = Some(event_id);
        if filter.admits(row)? {
            events.push((event_id, row.get("event")?));
        }
    }
    let events_full = events.len() == want;
    Ok(Scan {
        events,
        next: last.filter(|_| read == batch || events_full),
    })
}

/// Each distinct app the event history's events carry, in ascending order.
// spec: EVT#event-filters
pub fn apps(db: &Db) -> rusqlite::Result<Vec<String>> {
    // Stepping from one app to the next through the index reads one entry for
    // each app, where DISTINCT reads one for each event.
    let mut next = db.conn.prepare_cached(
        "SELECT app FROM event_history
         WHERE app IS NOT NULL AND app > ? ORDER BY app LIMIT 1",
    )?;
    let mut apps: Vec<String> = Vec::new();
    while let Some(app) = next
        .query_row([apps.last().map_or("", String::as_str)], |r| r.get(0))
        .optional()?
    {
        apps.push(app);
    }
    Ok(apps)
}

/// Each distinct actor the event history's events carry, by its kind and id.
// spec: EVT#event-filters
pub fn actors(db: &Db) -> rusqlite::Result<Vec<RecordedActor>> {
    let mut next = db.conn.prepare_cached(
        "SELECT actor_kind, actor_id FROM event_history
         WHERE actor_kind IS NOT NULL AND actor_id IS NOT NULL
           AND (actor_kind, actor_id) > (?, ?)
         ORDER BY actor_kind, actor_id LIMIT 1",
    )?;
    let mut display = db.conn.prepare_cached(
        "SELECT actor_display FROM event_history
         WHERE actor_kind = ? AND actor_id = ? AND actor_display IS NOT NULL
         ORDER BY event_id DESC LIMIT 1",
    )?;
    let mut actors: Vec<RecordedActor> = Vec::new();
    loop {
        // The empty kind comes before every other, and its empty id before
        // every id of its own.
        let (kind, id) = actors
            .last()
            .map_or(("", ""), |a| (a.kind.as_str(), a.id.as_str()));
        let Some((kind, id)) = next
            .query_row([kind, id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        else {
            return Ok(actors);
        };
        let display = display.query_row([&kind, &id], |r| r.get(0)).optional()?;
        actors.push(RecordedActor { kind, id, display });
    }
}

/// How much of the event history to keep.
#[derive(Debug, Clone, Copy)]
pub struct Retention {
    pub age: std::time::Duration,
    pub events: usize,
}

/// How many events there are beyond the number `retention` keeps, which is
/// counted once for a whole pruning: counting the history is a scan of it.
// spec: GC#retention
pub fn excess(db: &Db, retention: Retention) -> rusqlite::Result<i64> {
    let kept: i64 = db
        .conn
        .query_row("SELECT COUNT(*) FROM event_history", [], |r| r.get(0))?;
    Ok(kept.saturating_sub(i64::try_from(retention.events).unwrap_or(i64::MAX)))
}

/// Delete the oldest events past `age`, and up to `excess` more to bring the
/// history within the number retained, no more than `batch` in all, and return
/// how many were deleted. Each deletion takes from the `excess` the next step
/// is given, since the oldest events are the ones both take.
// spec: GC#retention
pub fn collect(
    db: &Db,
    age: std::time::Duration,
    excess: i64,
    batch: usize,
) -> rusqlite::Result<usize> {
    let now = jiff::Timestamp::now().as_microsecond();
    let age = i64::try_from(age.as_micros()).unwrap_or(i64::MAX);
    let batch = i64::try_from(batch).unwrap_or(i64::MAX);
    let aged = db.conn.execute(
        "DELETE FROM event_history WHERE event_id IN
             (SELECT event_id FROM event_history WHERE occurred_at < ?1 LIMIT ?2)",
        params![now.saturating_sub(age), batch],
    )?;
    let aged_count = i64::try_from(aged).unwrap_or(batch);
    let left = batch - aged_count;
    // Those past the age come out first, whatever their number, and are
    // themselves the oldest, so each takes from what is over the number kept.
    let excess = excess - aged_count;
    if excess <= 0 || left <= 0 {
        return Ok(aged);
    }
    let surplus = db.conn.execute(
        "DELETE FROM event_history WHERE event_id IN
             (SELECT event_id FROM event_history ORDER BY event_id LIMIT ?1)",
        [excess.min(left)],
    )?;
    Ok(aged + surplus)
}

#[cfg(test)]
mod tests;
