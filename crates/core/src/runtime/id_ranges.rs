//! The ID range each range holder's containers map their IDs 0 to 65535 onto,
//! allocated from the host's container ID range, recorded, and published in
//! the host's user database.
//!
//! The record in the database is the allocation. Publishing only shows it to
//! the host, so that the host's own allocators pass the block by and host tools
//! name the holder's processes and files. A publication is recorded (by its
//! name) before it is written and removed before its range is released, so a
//! stop at any point leaves nothing published that the database does not name.

use std::fmt;

use rusqlite::{OptionalExtension, params};

use crate::runtime::db::Db;

/// How many IDs a range holds: a container's IDs 0 to 65535.
pub const RANGE_SIZE: u32 = 65536;

/// The first ID of the host's container ID range.
// spec: LINUX#container-id-ranges
pub const POOL_FIRST: u32 = 0x0008_0000;

/// The last ID of the host's container ID range.
// spec: LINUX#container-id-ranges
pub const POOL_LAST: u32 = 0x6FFF_FFFF;

/// The prefix every published record's name begins with.
// spec: LINUX#container-id-ranges
pub const RECORD_PREFIX: &str = crate::reserved::ID_RANGE_RECORD_PREFIX;

/// The longest name a published record is given, so that host tools which keep
/// a fixed-width login name show it whole.
const RECORD_NAME_MAX: usize = 31;

/// A range holder: what a range is allocated to.
// spec: ACTU#range-holder
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Holder {
    /// A Deployment or Job instance, by its display name.
    Pod(String),
    /// A shell session, by its session id.
    Shell(String),
    /// The proxy, whichever slot runs it.
    Proxy,
    /// The resolver.
    Resolver,
}

impl Holder {
    pub fn pod(display_name: impl Into<String>) -> Self {
        Self::Pod(display_name.into())
    }

    pub fn shell(session_id: impl Into<String>) -> Self {
        Self::Shell(session_id.into())
    }

    pub fn proxy() -> Self {
        Self::Proxy
    }

    pub fn resolver() -> Self {
        Self::Resolver
    }

    /// The holder's kind and its identity within the kind, as recorded.
    fn columns(&self) -> (&'static str, &str) {
        match self {
            Self::Pod(display_name) => ("pod", display_name),
            Self::Shell(session_id) => ("shell", session_id),
            Self::Proxy => ("proxy", ""),
            Self::Resolver => ("resolver", ""),
        }
    }

    /// The holder recorded as `kind` and `id`, or `None` for a kind this build
    /// does not know.
    fn from_columns(kind: &str, id: String) -> Option<Self> {
        Some(match kind {
            "pod" => Self::Pod(id),
            "shell" => Self::Shell(id),
            "proxy" => Self::Proxy,
            "resolver" => Self::Resolver,
            _ => return None,
        })
    }

    /// A short, user-name-safe form of the holder, for its record's name.
    fn short(&self) -> String {
        let raw = match self {
            Self::Pod(display_name) => display_name.as_str(),
            Self::Shell(session_id) => return format!("sh-{}", sanitise(session_id, 8)),
            Self::Proxy => "proxy",
            Self::Resolver => "resolver",
        };
        sanitise(raw, 15)
    }
}

impl fmt::Display for Holder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, id) = self.columns();
        if id.is_empty() {
            f.write_str(kind)
        } else {
            write!(f, "{kind} {id}")
        }
    }
}

/// Lower-case ASCII letters, digits and single hyphens, at most `max` long,
/// never empty and never ending in a hyphen.
fn sanitise(raw: &str, max: usize) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        if out.len() == max {
            break;
        }
        out.push(c);
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push('x');
    }
    out
}

/// The name a range at `base` held by `holder` is published under: it begins
/// with [`RECORD_PREFIX`], identifies the holder, and ends with the block's
/// number, which no other range of this runtime shares.
// spec: LINUX#container-id-ranges
pub fn record_name(holder: &Holder, base: u32) -> String {
    let name = format!("{RECORD_PREFIX}{}-{}", holder.short(), base / RANGE_SIZE);
    debug_assert!(name.len() <= RECORD_NAME_MAX, "{name}");
    name
}

/// An allocated range, as recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdRange {
    pub base: u32,
    pub holder: Holder,
    pub record_name: String,
    pub published: bool,
    /// The holder is gone and the range is being released: its publication
    /// is removed, then its record.
    pub released: bool,
}

/// Whether a container started on the range at `observed` (none when it is in
/// no user namespace) is on its holder's range as recorded at `recorded`. A
/// holder with no recorded range has no container on it.
// spec: ACTU#user-namespaces
pub fn on_recorded_range(observed: Option<u32>, recorded: Option<u32>) -> bool {
    observed.is_some() && observed == recorded
}

/// IDs the host already holds, as ranges of `(first, count)`.
#[derive(Debug, Clone, Default)]
pub struct TakenIds {
    spans: Vec<(u32, u32)>,
}

impl TakenIds {
    pub fn new() -> Self {
        Self::default()
    }

    /// Note `count` IDs from `first` as held.
    pub fn add(&mut self, first: u32, count: u32) {
        if count > 0 {
            self.spans.push((first, count));
        }
    }

    /// Note one ID as held.
    pub fn add_id(&mut self, id: u32) {
        self.add(id, 1);
    }

    /// The held IDs as disjoint `[start, end)` spans in ascending order.
    fn merged(&self) -> Vec<(u64, u64)> {
        let mut spans: Vec<(u64, u64)> = self
            .spans
            .iter()
            .map(|&(first, count)| (u64::from(first), u64::from(first) + u64::from(count)))
            .collect();
        spans.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
        for (start, end) in spans {
            match merged.last_mut() {
                Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
                _ => merged.push((start, end)),
            }
        }
        merged
    }

    /// Whether any ID of `[first, first + count)` is held.
    pub fn overlaps(&self, first: u32, count: u32) -> bool {
        let end = u64::from(first) + u64::from(count);
        self.spans.iter().any(|&(f, c)| {
            let span_end = u64::from(f) + u64::from(c);
            u64::from(f) < end && u64::from(first) < span_end
        })
    }
}

/// The lowest block of the container ID range that no recorded range holds and
/// none of `taken` overlaps, or `None` when every block is held.
// spec: ACTU#user-namespaces
// spec: LINUX#container-id-ranges
pub fn choose_block(taken: &TakenIds, held: &[u32]) -> Option<u32> {
    // A host can hold tens of thousands of spans and the pool has as many
    // blocks, so both are walked once, in order, rather than every span
    // checked against every block.
    let held: std::collections::HashSet<u32> = held.iter().copied().collect();
    let mut spans = taken.merged().into_iter().peekable();
    let mut base = POOL_FIRST;
    loop {
        let last = base.checked_add(RANGE_SIZE - 1)?;
        if last > POOL_LAST {
            return None;
        }
        let (start, end) = (u64::from(base), u64::from(last) + 1);
        while spans.next_if(|&(_, span_end)| span_end <= start).is_some() {}
        let overlapped = spans
            .peek()
            .is_some_and(|&(span_start, _)| span_start < end);
        if !held.contains(&base) && !overlapped {
            return Some(base);
        }
        base = base.checked_add(RANGE_SIZE)?;
    }
}

/// The host's user database, as the allocator needs it.
///
/// A lookup that could not be made is an `Err`, never a negative answer: an
/// ID the database could not be asked about is not thereby free.
// spec: LINUX#container-id-ranges
pub trait UserDatabase: Send + Sync + 'static {
    /// Take the host's password file lock, held until the guard is dropped.
    fn lock(&self) -> std::io::Result<Box<dyn std::any::Any>>;

    /// Every ID any user or group, or any subordinate ID range, holds.
    fn taken(&self) -> Result<TakenIds, String>;

    /// Whether `name` resolves as a user or a group.
    fn name_resolves(&self, name: &str) -> Result<bool, String>;

    /// The name the user with ID `uid` resolves to, if any.
    fn uid_name(&self, uid: u32) -> Result<Option<String>, String>;

    /// The name the group with ID `gid` resolves to, if any.
    fn gid_name(&self, gid: u32) -> Result<Option<String>, String>;

    /// Whether lookups of users and groups consult the records [`publish`]
    /// writes.
    ///
    /// [`publish`]: UserDatabase::publish
    fn consults_published_records(&self) -> Result<bool, String>;

    /// Publish a range of `base` under `name`, replacing any publication of
    /// the same name.
    fn publish(&self, name: &str, base: u32) -> std::io::Result<()>;

    /// Remove the publication of a range of `base` under `name`; removing one
    /// that is not there succeeds. What another publisher has put under `base`
    /// is left in place.
    fn unpublish(&self, name: &str, base: u32) -> std::io::Result<()>;
}

#[derive(Debug)]
pub enum RangeError {
    Db(rusqlite::Error),
    /// The host's user database could not be read, so which IDs are free is
    /// not known.
    Undetermined(String),
    /// Every block of the container ID range is held.
    Exhausted,
    /// The password file lock could not be taken.
    Lock(std::io::Error),
    /// The range could not be published, or its publication removed.
    Publish {
        name: String,
        source: std::io::Error,
    },
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(e) => write!(f, "ID range record: {e}"),
            Self::Undetermined(e) => write!(
                f,
                "cannot tell which IDs the host's user database holds: {e}"
            ),
            Self::Exhausted => f.write_str("every block of the container ID range is in use"),
            Self::Lock(e) => write!(f, "cannot take the host's password file lock: {e}"),
            Self::Publish { name, source } => {
                write!(f, "cannot publish the ID range {name}: {source}")
            }
        }
    }
}

impl std::error::Error for RangeError {}

impl From<rusqlite::Error> for RangeError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}

fn row_to_range(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<IdRange>> {
    let base: i64 = row.get(0)?;
    let kind: String = row.get(1)?;
    let id: String = row.get(2)?;
    let record_name: String = row.get(3)?;
    let published: bool = row.get(4)?;
    let released: bool = row.get(5)?;
    let (Ok(base), Some(holder)) = (u32::try_from(base), Holder::from_columns(&kind, id)) else {
        return Ok(None);
    };
    Ok(Some(IdRange {
        base,
        holder,
        record_name,
        published,
        released,
    }))
}

const COLUMNS: &str = "base, holder_kind, holder_id, record_name, published, released";

/// The range recorded for `holder`, if it has one.
// spec: ACTU#user-namespaces
pub fn recorded(db: &Db, holder: &Holder) -> rusqlite::Result<Option<IdRange>> {
    let (kind, id) = holder.columns();
    db.conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM id_ranges WHERE holder_kind = ?1 AND holder_id = ?2"),
            params![kind, id],
            row_to_range,
        )
        .optional()
        .map(Option::flatten)
}

/// Every recorded range.
///
/// A row this build cannot read, such as one naming a holder kind it does not
/// know, still holds its block: its base is in `held_bases` even though it is
/// left out of the ranges.
pub fn all(db: &Db) -> rusqlite::Result<(Vec<IdRange>, Vec<u32>)> {
    let mut stmt = db
        .conn
        .prepare(&format!("SELECT {COLUMNS} FROM id_ranges ORDER BY base"))?;
    let mut ranges = Vec::new();
    let mut held = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let Ok(base) = u32::try_from(row.get::<_, i64>(0)?) {
            held.push(base);
        }
        if let Some(range) = row_to_range(row)? {
            ranges.push(range);
        }
    }
    Ok((ranges, held))
}

fn insert(db: &Db, range: &IdRange) -> rusqlite::Result<()> {
    let (kind, id) = range.holder.columns();
    db.conn.execute(
        "INSERT INTO id_ranges (base, holder_kind, holder_id, record_name, published) \
         VALUES (?1, ?2, ?3, ?4, 0)",
        params![i64::from(range.base), kind, id, range.record_name],
    )?;
    Ok(())
}

fn set_published(db: &Db, base: u32, published: bool) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE id_ranges SET published = ?2 WHERE base = ?1",
        params![i64::from(base), published],
    )?;
    Ok(())
}

fn set_released(db: &Db, base: u32) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE id_ranges SET released = 1 WHERE base = ?1",
        params![i64::from(base)],
    )?;
    Ok(())
}

fn delete(db: &Db, base: u32) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM id_ranges WHERE base = ?1",
        params![i64::from(base)],
    )?;
    Ok(())
}

/// The published range of `holder`: the one it holds, published again if its
/// publication is not recorded as made, or a new one allocated and published.
///
/// A new range is chosen, recorded and published under the host's password
/// file lock; when the publication fails, the record is removed before the
/// lock is released, so no other allocator ever sees the block free while it
/// is recorded here.
// spec: ACTU#user-namespaces
// spec: LINUX#container-id-ranges
pub fn ensure(db: &Db, users: &dyn UserDatabase, holder: &Holder) -> Result<IdRange, RangeError> {
    if let Some(mut range) = recorded(db, holder)? {
        if range.released {
            // The holder's earlier range was being released when it came
            // back: finish that, and give it a fresh one.
            finish_release(db, users, &range)?;
        } else {
            if range.published || publish_again(db, users, &range)? {
                range.published = true;
                return Ok(range);
            }
        }
    }

    let _lock = users.lock().map_err(RangeError::Lock)?;
    let taken = users.taken().map_err(RangeError::Undetermined)?;
    let (_, mut held) = all(db)?;
    loop {
        let base = choose_block(&taken, &held).ok_or(RangeError::Exhausted)?;
        let name = record_name(holder, base);
        if users
            .name_resolves(&name)
            .map_err(RangeError::Undetermined)?
        {
            held.push(base);
            continue;
        }
        let mut range = IdRange {
            base,
            holder: holder.clone(),
            record_name: name,
            published: false,
            released: false,
        };
        insert(db, &range)?;
        if let Err(e) = publish(db, users, &range) {
            if let Err(cleanup) = users.unpublish(&range.record_name, base) {
                tracing::warn!(
                    name = %range.record_name,
                    "cannot remove a partial publication of an abandoned ID range: {cleanup}"
                );
                return Err(e);
            }
            delete(db, base)?;
            return Err(e);
        }
        range.published = true;
        return Ok(range);
    }
}

/// Publish a range already held again, under the host's password file lock.
/// Returns whether it was published: a range whose first ID resolves to
/// another user or group record was taken by another allocator while it was
/// not published, or overlaps a group of the host's, so it is given up
/// instead. What remains of its own publication is removed, then its record,
/// and its holder is given a fresh range the next time one is ensured for it.
// spec: LINUX#container-id-ranges
fn publish_again(db: &Db, users: &dyn UserDatabase, range: &IdRange) -> Result<bool, RangeError> {
    let _lock = users.lock().map_err(RangeError::Lock)?;
    let undetermined = RangeError::Undetermined;
    let user = users.uid_name(range.base).map_err(undetermined)?;
    let group = users.gid_name(range.base).map_err(undetermined)?;
    if let Some(other) = [&user, &group]
        .into_iter()
        .flatten()
        .find(|name| **name != range.record_name)
    {
        tracing::warn!(
            holder = %range.holder,
            base = range.base,
            %other,
            "an ID range's first ID resolves to another record, so the range is given up"
        );
        // What remains of its own publication is removed whatever the
        // lookups found: one consulted ahead of the published records hides
        // them, and once the record is gone nothing else names them.
        users
            .unpublish(&range.record_name, range.base)
            .map_err(|source| RangeError::Publish {
                name: range.record_name.clone(),
                source,
            })?;
        delete(db, range.base)?;
        return Ok(false);
    }
    publish(db, users, range)?;
    Ok(true)
}

fn publish(db: &Db, users: &dyn UserDatabase, range: &IdRange) -> Result<(), RangeError> {
    users
        .publish(&range.record_name, range.base)
        .map_err(|source| RangeError::Publish {
            name: range.record_name.clone(),
            source,
        })?;
    set_published(db, range.base, true)?;
    Ok(())
}

/// Release `holder`'s range, once the caller has established that no unit and
/// no container of the holder exists: its publication is removed first, then
/// its record.
// spec: ACTU#user-namespaces
pub fn release(db: &Db, users: &dyn UserDatabase, holder: &Holder) -> Result<(), RangeError> {
    let Some(range) = recorded(db, holder)? else {
        return Ok(());
    };
    set_released(db, range.base)?;
    finish_release(db, users, &range)
}

/// Remove a released range's publication, then its record.
fn finish_release(db: &Db, users: &dyn UserDatabase, range: &IdRange) -> Result<(), RangeError> {
    users
        .unpublish(&range.record_name, range.base)
        .map_err(|source| RangeError::Publish {
            name: range.record_name.clone(),
            source,
        })?;
    set_published(db, range.base, false)?;
    delete(db, range.base)?;
    Ok(())
}

/// Note every held range as not yet published, as the runtime does when it
/// starts: the host's user database may have lost its publications with a
/// restart of the host, so [`settle`] publishes each again.
// spec: ACTU#user-namespaces
pub fn mark_all_unpublished(db: &Db) -> rusqlite::Result<()> {
    db.conn
        .execute("UPDATE id_ranges SET published = 0 WHERE released = 0", [])?;
    Ok(())
}

/// Bring every recorded range's publication to where its record says it
/// should be: a held range not yet published is published again, or given up
/// when another allocator has taken its block, and a released
/// one has its publication removed, then its record. Returns each range that
/// could not be settled, with why.
// spec: ACTU#user-namespaces
pub fn settle(db: &Db, users: &dyn UserDatabase) -> rusqlite::Result<Vec<(IdRange, RangeError)>> {
    let (ranges, _) = all(db)?;
    let mut failed = Vec::new();
    for range in ranges {
        let outcome = if range.released {
            finish_release(db, users, &range)
        } else if !range.published {
            publish_again(db, users, &range).map(drop)
        } else {
            Ok(())
        };
        match outcome {
            Ok(()) => {}
            Err(RangeError::Db(e)) => return Err(e),
            Err(e) => failed.push((range, e)),
        }
    }
    Ok(failed)
}

/// Whether the host's user database can be read and resolves the ranges
/// this runtime publishes: it consults the published records, and every
/// published range's first ID resolves to its record's name as a user and as
/// a group. An `Err` is a
/// database that could not be asked, never a "no".
///
/// A published range that does not resolve has lost its publication, as when
/// a record is removed while the runtime runs, so it is marked for [`settle`]
/// to publish again.
// spec: ACTU#user-namespace-facilities
pub fn user_database_resolves(db: &Db, users: &dyn UserDatabase) -> Result<bool, String> {
    if !users.consults_published_records()? {
        return Ok(false);
    }
    let (ranges, _) = all(db).map_err(|e| format!("reading the ID range records: {e}"))?;
    let mut resolves = true;
    for range in ranges.iter().filter(|r| r.published && !r.released) {
        let own = Some(range.record_name.as_str());
        if users.uid_name(range.base)?.as_deref() == own
            && users.gid_name(range.base)?.as_deref() == own
        {
            continue;
        }
        resolves = false;
        set_published(db, range.base, false)
            .map_err(|e| format!("marking an ID range for publishing: {e}"))?;
    }
    Ok(resolves)
}

#[cfg(test)]
mod tests;
