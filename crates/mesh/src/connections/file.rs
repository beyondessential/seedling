//! The database that the log is in.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    time::Duration,
};

use grove::{address::MeshName, id::NodeId};
use jiff::Timestamp;
use rusqlite::{Connection, Row, ToSql, TransactionBehavior, named_params, params};
use seedling_core::runtime::{
    mesh::control::{Discarded, Discards, MarkParams, Taken, Unmarked, UnmarkedParams},
    private_files,
};
use seedling_protocol::mesh::services::{
    ConnectionState, ConnectionsParams, ConnectionsResult, LoggedConnection,
};
use serde::de::DeserializeOwned;

use super::{Entry, LogError, Result, migrate};
use crate::forms::Named;

const DAY: i64 = 24 * 60 * 60 * 1000;

/// How long an entry is kept after it ended, and how long where a backup holds
/// it.
// spec: MSVC#connection-log
const KEPT_FOR: i64 = 90 * DAY;
const KEPT_BACKED_UP_FOR: i64 = 7 * DAY;

/// How much the database may take on disk, less what SQLite keeps beside it,
/// and what it is brought down to once it takes more.
// spec: MSVC#connection-log
const MAX_SIZE: u64 = 1008 << 20;
const ROOMY_SIZE: u64 = 992 << 20;

/// How long to wait for another program that has the database.
const BUSY_FOR: Duration = Duration::from_secs(1);

/// How many entries to discard before looking at how much room that made.
const DISCARD_AT_ONCE: usize = 1000;

/// How many entries to give at most.
// spec: MSHM#listing-connections
const LISTED: i64 = 500;

pub(super) struct File {
    connection: Connection,
    series: u64,
    max_size: u64,
    roomy_size: u64,
}

impl File {
    pub(super) fn open(path: &Path) -> Result<Self> {
        private_files::prepare_private_database(path)?;
        let connection = Connection::open(path)?;
        connection.busy_timeout(BUSY_FOR)?;
        // The first of these does something only while there are no tables. An
        // entry has to be on the disk before its number is told to anyone, as
        // the number would otherwise be used again after a power cut.
        connection.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA journal_size_limit = 8388608;",
        )?;
        migrate::migrate(&connection)?;
        let series =
            connection.query_row("SELECT series FROM series", [], |row| row.get::<_, i64>(0))?;
        Ok(Self {
            connection,
            series: series.cast_unsigned(),
            max_size: MAX_SIZE,
            roomy_size: ROOMY_SIZE,
        })
    }

    #[cfg(test)]
    pub(super) fn limit(&mut self, max_size: u64) {
        self.max_size = max_size;
        self.roomy_size = max_size / 10 * 9;
    }

    #[cfg(test)]
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(super) fn series(&self) -> u64 {
        self.series
    }

    /// Take every connection that the log has as open to be lost, apart from
    /// those that are known to be open.
    // spec: MSVC#connection-log
    pub(super) fn lose_open(&mut self, known: &HashSet<i64>, now: i64) -> Result<()> {
        let open: Vec<i64> = self
            .connection
            .prepare("SELECT id FROM connection WHERE state = 'open'")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let transaction = self.connection.transaction()?;
        for id in open.iter().filter(|id| !known.contains(id)) {
            transaction.execute(
                "UPDATE connection SET state = 'lost', ended_ms = max(opened_ms, ?2) WHERE id = ?1",
                [id, &now],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Write whichever entries have changed, in the order they were made.
    pub(super) fn write(&mut self, entries: &mut BTreeMap<u64, Entry>) -> Result<()> {
        if entries.values().all(|entry| !entry.unwritten) {
            return Ok(());
        }
        let mut rows = HashMap::new();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut change = transaction.prepare_cached(
                "UPDATE connection SET
                     state = :state, count = :count, closed_ms = :closed, ended_ms = :ended,
                     sent = :sent, received = :received
                 WHERE id = :id",
            )?;
            let mut add = transaction.prepare_cached(
                "INSERT INTO connection (
                     direction, node, description, service, port, protocol, state, reason,
                     count, opened_ms, closed_ms, ended_ms, sent, received
                 ) VALUES (
                     :direction, :node, :description, :service, :port, :protocol, :state, :reason,
                     :count, :opened, :closed, :ended, :sent, :received
                 )",
            )?;
            for (key, entry) in entries.iter().filter(|(_, entry)| entry.unwritten) {
                let of = &entry.subject;
                let is_closed = entry.state == ConnectionState::Closed;
                let volume = entry.volume.as_ref().filter(|_| is_closed);
                let sent = volume.map(|volume| volume.sent().cast_signed());
                let received = volume.map(|volume| volume.received().cast_signed());
                let changed = match entry.row {
                    None => 0,
                    Some(id) => change.execute(named_params! {
                        ":id": id,
                        ":state": entry.state.as_str(),
                        ":count": entry.count.cast_signed(),
                        ":closed": entry.closed,
                        ":ended": entry.ended,
                        ":sent": sent,
                        ":received": received,
                    })?,
                };
                if changed == 0 {
                    add.execute(named_params! {
                        ":direction": of.direction.as_str(),
                        ":node": &of.node.as_bytes()[..],
                        ":description": of.description,
                        ":service": of.service,
                        ":port": of.port,
                        ":protocol": of.protocol.as_str(),
                        ":state": entry.state.as_str(),
                        ":reason": entry.reason.map(|reason| reason.as_str()),
                        ":count": entry.count.cast_signed(),
                        ":opened": entry.opened,
                        ":closed": entry.closed,
                        ":ended": entry.ended,
                        ":sent": sent,
                        ":received": received,
                    })?;
                    rows.insert(*key, transaction.last_insert_rowid());
                }
            }
        }
        transaction.commit()?;
        for (key, entry) in entries {
            entry.unwritten = false;
            if let Some(row) = rows.get(key) {
                entry.row = Some(*row);
            }
        }
        Ok(())
    }

    // spec: MSHM#listing-connections
    pub(super) fn list(
        &self,
        node: Option<&Named>,
        asked: &ConnectionsParams,
        volumes: &HashMap<i64, (u64, u64)>,
    ) -> Result<ConnectionsResult> {
        let limit = asked.limit.unwrap_or(100).clamp(1, LISTED);
        let node = match node {
            None => None,
            Some(node) => match self.held(node)? {
                Some(node) => Some(node.as_bytes().to_vec()),
                None => {
                    return Ok(ConnectionsResult {
                        connections: Vec::new(),
                        more: false,
                    });
                }
            },
        };
        let direction = asked.direction.map(|direction| direction.as_str());
        let state = asked.state.map(|state| state.as_str());
        let from = asked.from.map(|from| from.as_millisecond());
        // One that opened within the same millisecond opened before this.
        let to = asked.to.map(|to| {
            let whole = to.as_millisecond();
            let has_part = to.as_nanosecond() > i128::from(whole) * 1_000_000;
            whole + i64::from(has_part)
        });
        let conditions: [(&str, &str, Option<&dyn ToSql>); 7] = [
            ("id < :before", ":before", sql(&asked.before)),
            ("node = :node", ":node", sql(&node)),
            ("service = :service", ":service", sql(&asked.service)),
            ("direction = :direction", ":direction", sql(&direction)),
            ("state = :state", ":state", sql(&state)),
            // When one that was lost closed is known only to be before it was
            // found to be.
            (
                "(state = 'open' OR coalesce(closed_ms, ended_ms) >= :from)",
                ":from",
                sql(&from),
            ),
            ("opened_ms < :to", ":to", sql(&to)),
        ];
        let given = conditions.iter().filter(|(.., value)| value.is_some());
        let conditions: Vec<&str> = given.clone().map(|(condition, ..)| *condition).collect();
        let mut query = format!("SELECT {MEMBERS} FROM connection");
        if !conditions.is_empty() {
            query += " WHERE ";
            query += &conditions.join(" AND ");
        }
        query += " ORDER BY id DESC LIMIT :limit";
        let most = limit + 1;
        let mut values: Vec<(&str, &dyn ToSql)> = given
            .filter_map(|(_, name, value)| Some((*name, (*value)?)))
            .collect();
        values.push((":limit", &most));
        let mut connections = self.read(&query, &values[..])?;
        let more = connections.len() as i64 > limit;
        connections.truncate(limit as usize);
        for listed in &mut connections {
            if let Some((sent, received)) = volumes.get(&listed.connection_id) {
                listed.bytes_sent = Some(*sent);
                listed.bytes_received = Some(*received);
            }
        }
        Ok(ConnectionsResult { connections, more })
    }

    /// The node that somebody named, which nothing but the log may know of.
    fn held(&self, named: &Named) -> Result<Option<NodeId>> {
        let name = match named {
            Named::Id(node) => return Ok(Some(*node)),
            Named::Name(name) => name,
        };
        // Each step is a look in the index, where a plain query would go through
        // every entry.
        let mut statement = self.connection.prepare(
            "WITH RECURSIVE held (node) AS (
                 SELECT min(node) FROM connection
                 UNION ALL
                 SELECT (SELECT min(node) FROM connection WHERE node > held.node)
                 FROM held WHERE held.node IS NOT NULL
             )
             SELECT node FROM held WHERE node IS NOT NULL",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let node = node_id(row.get(0)?)?;
            if name.is_of(node) {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    fn read(&self, query: &str, values: &[(&str, &dyn ToSql)]) -> Result<Vec<LoggedConnection>> {
        let mut statement = self.connection.prepare(query)?;
        let mut rows = statement.query(values)?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            found.push(entry(row)?);
        }
        Ok(found)
    }

    // spec: MPRC#connection-log-storage
    pub(super) fn unmarked(&self, asked: &UnmarkedParams, now: i64) -> Result<Unmarked> {
        let limit = asked.limit.clamp(1, 10_000);
        let query = format!(
            "SELECT {MEMBERS} FROM connection
             WHERE id > :after AND backed_up = 0 AND ended_ms <= :now ORDER BY id LIMIT :limit"
        );
        let most = limit as i64 + 1;
        let values = named_params! { ":after": asked.after, ":now": now, ":limit": most };
        let mut connections = self.read(&query, values)?;
        let more = connections.len() > limit;
        connections.truncate(limit);
        Ok(Unmarked {
            series: self.series,
            connections,
            more,
        })
    }

    // spec: MPRC#connection-log-storage
    pub(super) fn mark(&mut self, held: &MarkParams, now: i64) -> Result<()> {
        if held.series != self.series {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        for (first, last) in &held.held {
            transaction.execute(
                "UPDATE connection SET backed_up = 1
                 WHERE id BETWEEN ?1 AND ?2 AND ended_ms <= ?3 AND backed_up = 0",
                [first, last, &now],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Discard what has been kept for long enough, and give how many of those no
    /// backup held.
    // spec: MSVC#connection-log
    pub(super) fn discard_old(&mut self, now: i64) -> Result<usize> {
        let transaction = self.connection.transaction()?;
        let discard = "DELETE FROM connection WHERE backed_up = ?1 AND ended_ms <= ?2";
        let kept = transaction.execute(discard, [1, now - KEPT_BACKED_UP_FOR])?;
        let lost = transaction.execute(discard, [0, now - KEPT_FOR])?;
        transaction.commit()?;
        if kept + lost > 0 {
            self.shrink()?;
        }
        Ok(lost)
    }

    fn size(connection: &Connection) -> Result<u64> {
        let size = "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size";
        let size: i64 = connection.query_row(size, [], |row| row.get(0))?;
        Ok(size.cast_unsigned())
    }

    /// Take what is no longer used out of the database.
    fn vacuum(connection: &Connection) -> Result<()> {
        // It frees one page for each row that is asked for.
        let mut statement = connection.prepare_cached("PRAGMA incremental_vacuum")?;
        let mut rows = statement.query([])?;
        while rows.next()?.is_some() {}
        Ok(())
    }

    /// Give back to the disk what is no longer used.
    fn shrink(&self) -> Result<()> {
        Self::vacuum(&self.connection)?;
        Ok(self
            .connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?)
    }

    /// Discard entries while the log takes too much space. Gives what of it no
    /// backup held, which is kept until the runtime has heard.
    // spec: MSVC#connection-log
    // spec: MPRC#connection-log-storage
    pub(super) fn make_room(&mut self, now: i64) -> Result<Option<Discarded>> {
        if Self::size(&self.connection)? <= self.max_size {
            return Ok(None);
        }
        let mut lost: Option<(i64, i64)> = None;
        let transaction = self.connection.transaction()?;
        for which in [
            "backed_up = 1",
            "backed_up = 0 AND state = 'refused'",
            "backed_up = 0",
        ] {
            let discard = format!(
                "DELETE FROM connection WHERE id IN (
                     SELECT id FROM connection WHERE {which} AND ended_ms <= ?1
                     ORDER BY ended_ms LIMIT {DISCARD_AT_ONCE}
                 ) RETURNING opened_ms, backed_up"
            );
            while Self::size(&transaction)? > self.roomy_size {
                let discarded: Vec<(i64, bool)> = transaction
                    .prepare_cached(&discard)?
                    .query_map([now], |row| row.try_into())?
                    .collect::<rusqlite::Result<_>>()?;
                if discarded.is_empty() {
                    break;
                }
                for (opened, _) in discarded.iter().filter(|(_, backed_up)| !backed_up) {
                    let (oldest, newest) = lost.get_or_insert((*opened, *opened));
                    *oldest = (*oldest).min(*opened);
                    *newest = (*newest).max(*opened);
                }
                Self::vacuum(&transaction)?;
            }
        }
        let lost = match lost {
            None => None,
            Some((oldest, newest)) => {
                transaction.execute(
                    "INSERT INTO discarded (oldest_ms, newest_ms) VALUES (?1, ?2)",
                    [oldest, newest],
                )?;
                Some(Discarded {
                    number: transaction.last_insert_rowid().cast_unsigned(),
                    oldest: time(oldest)?,
                    newest: time(newest)?,
                })
            }
        };
        transaction.commit()?;
        self.shrink()?;
        Ok(lost)
    }

    // spec: MPRC#connection-log-storage
    pub(super) fn discards(&self) -> Result<Discards> {
        let mut statement = self.connection.prepare_cached(
            "SELECT number, oldest_ms, newest_ms FROM discarded ORDER BY number LIMIT 100",
        )?;
        let mut rows = statement.query([])?;
        let mut discarded = Vec::new();
        while let Some(row) = rows.next()? {
            discarded.push(Discarded {
                number: row.get::<_, i64>(0)?.cast_unsigned(),
                oldest: time(row.get(1)?)?,
                newest: time(row.get(2)?)?,
            });
        }
        Ok(Discards {
            series: self.series,
            discarded,
        })
    }

    pub(super) fn take_discards(&self, up_to: Taken) -> Result<()> {
        if up_to.series == self.series {
            self.connection.execute(
                "DELETE FROM discarded WHERE number <= ?1",
                params![up_to.number.cast_signed()],
            )?;
        }
        Ok(())
    }
}

const MEMBERS: &str = "id, direction, node, description, service, port, protocol, state, reason, \
                       count, opened_ms, closed_ms, sent, received";

fn sql<T: ToSql>(value: &Option<T>) -> Option<&dyn ToSql> {
    value.as_ref().map(|value| value as &dyn ToSql)
}

fn garbled(what: impl ToString) -> LogError {
    LogError::Garbled {
        what: what.to_string(),
    }
}

fn time(ms: i64) -> Result<Timestamp> {
    Timestamp::from_millisecond(ms).map_err(garbled)
}

fn word<T: DeserializeOwned>(word: String) -> Result<T> {
    serde_json::from_value(word.into()).map_err(garbled)
}

fn node_id(held: Vec<u8>) -> Result<NodeId> {
    let bytes = held.try_into().map_err(|_| garbled("a node ID"))?;
    Ok(NodeId::from_bytes(bytes))
}

fn entry(row: &Row<'_>) -> Result<LoggedConnection> {
    let node = node_id(row.get("node")?)?;
    let reason: Option<String> = row.get("reason")?;
    let closed: Option<i64> = row.get("closed_ms")?;
    let sent: Option<i64> = row.get("sent")?;
    let received: Option<i64> = row.get("received")?;
    Ok(LoggedConnection {
        connection_id: row.get("id")?,
        direction: word(row.get("direction")?)?,
        node_id: node.to_string(),
        mesh_name: MeshName::of(node).to_string(),
        description: row.get("description")?,
        service: row.get("service")?,
        port: row.get("port")?,
        protocol: word(row.get("protocol")?)?,
        state: word(row.get("state")?)?,
        reason: reason.map(word).transpose()?,
        count: row.get::<_, i64>("count")?.cast_unsigned(),
        opened_at: time(row.get("opened_ms")?)?,
        closed_at: closed.map(time).transpose()?,
        bytes_sent: sent.map(i64::cast_unsigned),
        bytes_received: received.map(i64::cast_unsigned),
    })
}
