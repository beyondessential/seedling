//! The log of connections to services, in a database of its own.
//!
//! One thread has the database. What it can't write it holds on to, so that
//! traffic never waits for the log and the log catches up with the traffic.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use grove::{id::NodeId, node::Volume};
use jiff::Timestamp;
use seedling_core::runtime::{
    db::migrate::MigrateError,
    mesh::control::{Discarded, Discards, MarkParams, Taken, Unmarked, UnmarkedParams},
    retry::Backoff,
};
use seedling_protocol::mesh::services::{
    ConnectionState, ConnectionsParams, ConnectionsResult, Direction, Protocol, RefusedFor,
};
use snafu::Snafu;
use tokio::sync::{oneshot, watch};
use tracing::{error, info, warn};

use self::file::File;
use crate::forms::Named;

mod file;
mod migrate;

/// How long after a refusal others like it are counted with it.
// spec: MSVC#connection-log
const COUNTED_FOR: i64 = 60 * 1000;

/// How long to wait before trying again a log that failed, at first and at most.
// spec: MPRC#connection-log-storage
const AGAIN: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(5 * 60));

/// How often to look for entries that have been kept for long enough.
const DISCARD_EVERY: Duration = Duration::from_secs(60 * 60);

/// How many entries of connections that are over to hold while they can't be
/// written.
const HELD: usize = 10_000;

/// What the time is, in milliseconds since 1970.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| Timestamp::now().as_millisecond())
}

#[derive(Debug, Snafu)]
pub enum LogError {
    #[snafu(display("{source}"), context(false))]
    Database { source: rusqlite::Error },
    #[snafu(display("it could not be opened: {source}"), context(false))]
    File { source: std::io::Error },
    #[snafu(display("{source}"), context(false))]
    Migrate { source: MigrateError },
    #[snafu(display("an entry of it cannot be read: {what}"))]
    Garbled { what: String },
    #[snafu(display("the thread that writes it has stopped"))]
    Stopped,
}

type Result<T, E = LogError> = std::result::Result<T, E>;

/// Who a connection is with, and to what.
// spec: MSVC#connection-log
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Subject {
    pub direction: Direction,
    pub node: NodeId,
    pub description: Option<String>,
    pub service: Option<String>,
    pub port: u16,
    pub protocol: Protocol,
}

/// How the log is getting on, for the runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// Why it can't be read or written, while it can't.
    pub problem: Option<String>,
    pub discards: Option<Discards>,
}

/// The log, as whatever carries connections has it.
#[derive(Clone)]
pub struct ConnectionLog {
    orders: mpsc::Sender<Order>,
    standing: watch::Receiver<Standing>,
    clock: Clock,
    next: Arc<AtomicU64>,
}

enum Order {
    Opened {
        key: u64,
        subject: Subject,
        volume: Arc<Volume>,
        at: i64,
    },
    Closed {
        key: u64,
        at: i64,
    },
    Refused {
        key: u64,
        subject: Subject,
        reason: RefusedFor,
        at: i64,
    },
    Do(Box<dyn FnOnce(&mut Book) + Send>),
}

/// An open connection that is in the log. Dropping this says that it closed.
pub struct Recording {
    key: u64,
    log: ConnectionLog,
}

impl Drop for Recording {
    fn drop(&mut self) {
        let at = (self.log.clock)();
        let _ = self.log.orders.send(Order::Closed { key: self.key, at });
    }
}

impl ConnectionLog {
    /// Open the log at a path, or go on without it until it can be opened.
    pub fn start(path: PathBuf, clock: Clock) -> std::io::Result<Self> {
        let (orders, ordered) = mpsc::channel();
        let (stands, standing) = watch::channel(Standing::default());
        let book = Book::new(path, clock.clone(), stands);
        std::thread::Builder::new()
            .name("connection-log".into())
            .spawn(move || book.run(&ordered))?;
        Ok(Self {
            orders,
            standing,
            clock,
            next: Arc::default(),
        })
    }

    pub fn standing(&self) -> watch::Receiver<Standing> {
        self.standing.clone()
    }

    /// Record a connection as it opens.
    // spec: MSVC#connection-log
    pub fn opened(&self, subject: Subject, volume: Arc<Volume>) -> Recording {
        let key = self.next.fetch_add(1, Ordering::Relaxed);
        let _ = self.orders.send(Order::Opened {
            key,
            subject,
            volume,
            at: (self.clock)(),
        });
        Recording {
            key,
            log: self.clone(),
        }
    }

    /// Record a connection that never opened.
    // spec: MSVC#connection-log
    pub fn refused(&self, subject: Subject, reason: RefusedFor) {
        let _ = self.orders.send(Order::Refused {
            key: self.next.fetch_add(1, Ordering::Relaxed),
            subject,
            reason,
            at: (self.clock)(),
        });
    }

    async fn ask<T: Send + 'static>(
        &self,
        what: impl FnOnce(&mut Book) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (sender, answer) = oneshot::channel();
        let order = Order::Do(Box::new(move |book| {
            let _ = sender.send(what(book));
        }));
        let _ = self.orders.send(order);
        answer.await.unwrap_or(Err(LogError::Stopped))
    }

    /// The entries that meet every condition given.
    // spec: MSHM#listing-connections
    pub async fn list(
        &self,
        node: Option<Named>,
        asked: ConnectionsParams,
    ) -> Result<ConnectionsResult> {
        self.ask(move |book| {
            let volumes = book.volumes();
            book.file()?.list(node.as_ref(), &asked, &volumes)
        })
        .await
    }

    // spec: MPRC#connection-log-storage
    pub async fn unmarked(&self, asked: UnmarkedParams) -> Result<Unmarked> {
        self.ask(move |book| {
            let now = (book.clock)();
            book.file()?.unmarked(&asked, now)
        })
        .await
    }

    /// Note that a successful backup holds some entries. Those of another log
    /// are passed over.
    // spec: MPRC#connection-log-storage
    pub async fn mark(&self, held: MarkParams) -> Result<()> {
        self.ask(move |book| {
            let now = (book.clock)();
            book.file()?.mark(&held, now)?;
            book.discard();
            Ok(())
        })
        .await
    }

    /// Forget what was discarded, up to what the runtime has recorded.
    // spec: MPRC#connection-log-storage
    pub async fn take_discards(&self, up_to: Taken) -> Result<()> {
        self.ask(move |book| {
            book.file()?.take_discards(up_to)?;
            book.say();
            Ok(())
        })
        .await
    }

    /// Record everything still open as closed, as this process is stopping.
    pub async fn finish(&self) {
        let finished = self.ask(|book| {
            let now = (book.clock)();
            let open: Vec<_> = book.open_keys().collect();
            for key in open {
                book.close(key, now);
            }
            book.flush();
            Ok(())
        });
        if let Err(error) = finished.await {
            error!("the connection log was not finished: {error}");
        }
    }
}

/// An entry that is not over, or that has yet to be written.
struct Entry {
    subject: Subject,
    /// Its number in the log, once it has one.
    row: Option<i64>,
    unwritten: bool,
    volume: Option<Arc<Volume>>,
    state: ConnectionState,
    reason: Option<RefusedFor>,
    count: u64,
    opened: i64,
    closed: Option<i64>,
    /// When it stops changing.
    ended: Option<i64>,
}

/// What the thread of the log goes by.
struct Book {
    path: PathBuf,
    clock: Clock,
    file: Option<File>,
    /// The log that the numbers held are of.
    series: Option<u64>,
    /// By when they were made.
    entries: BTreeMap<u64, Entry>,
    /// The refusals that others like them would be counted with.
    counting: HashMap<(Subject, RefusedFor), u64>,
    /// How many entries had to be left out of the log since it last worked.
    left_out: u64,
    backoff: Backoff,
    /// When to try the log again, while it has failed.
    try_at: Option<Instant>,
    discard_at: Instant,
    stands: watch::Sender<Standing>,
}

impl Book {
    fn new(path: PathBuf, clock: Clock, stands: watch::Sender<Standing>) -> Self {
        Self {
            path,
            clock,
            file: None,
            series: None,
            entries: BTreeMap::new(),
            counting: HashMap::new(),
            left_out: 0,
            backoff: Backoff::new(AGAIN.0, AGAIN.1),
            try_at: None,
            discard_at: Instant::now(),
            stands,
        }
    }

    fn run(mut self, orders: &mpsc::Receiver<Order>) {
        self.flush();
        loop {
            let due = self.try_at.unwrap_or(self.discard_at);
            match orders.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(order) => self.follow(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.flush(),
            }
            // Whatever has come meanwhile is written along with it.
            while let Ok(order) = orders.try_recv() {
                self.follow(order);
            }
            let is_due = self.try_at.is_none_or(|at| at <= Instant::now());
            if is_due {
                self.flush();
                if self.discard_at <= Instant::now() {
                    self.discard();
                }
            }
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Opened {
                key,
                subject,
                volume,
                at,
            } => {
                let entry = Entry {
                    subject,
                    row: None,
                    unwritten: true,
                    volume: Some(volume),
                    state: ConnectionState::Open,
                    reason: None,
                    count: 1,
                    opened: at,
                    closed: None,
                    ended: None,
                };
                self.entries.insert(key, entry);
            }
            Order::Closed { key, at } => self.close(key, at),
            Order::Refused {
                key,
                subject,
                reason,
                at,
            } => self.refuse(key, subject, reason, at),
            Order::Do(what) => {
                if self.try_at.is_none() {
                    self.flush();
                }
                what(self);
            }
        }
        self.leave_out();
    }

    fn close(&mut self, key: u64, at: i64) {
        if let Some(entry) = self.entries.get_mut(&key) {
            // A clock that was set back would have it close before it opened.
            let at = at.max(entry.opened);
            entry.state = ConnectionState::Closed;
            entry.closed = Some(at);
            entry.ended = Some(at);
            entry.unwritten = true;
        }
    }

    // spec: MSVC#connection-log
    fn refuse(&mut self, key: u64, subject: Subject, reason: RefusedFor, at: i64) {
        let alike = (subject, reason);
        if let Some(held) = self.counting.get(&alike)
            && let Some(entry) = self.entries.get_mut(held)
            && (entry.opened..entry.opened + COUNTED_FOR).contains(&at)
        {
            entry.count += 1;
            entry.closed = entry.closed.max(Some(at));
            entry.unwritten = true;
            return;
        }
        let entry = Entry {
            subject: alike.0.clone(),
            row: None,
            unwritten: true,
            volume: None,
            state: ConnectionState::Refused,
            reason: Some(reason),
            count: 1,
            opened: at,
            closed: Some(at),
            ended: Some(at + COUNTED_FOR),
        };
        self.counting.insert(alike, key);
        self.entries.insert(key, entry);
    }

    fn open_keys(&self) -> impl Iterator<Item = u64> {
        let open = self.entries.iter().filter(|(_, held)| held.ended.is_none());
        open.map(|(key, _)| *key)
    }

    /// The volume so far of each open connection, by its number in the log.
    fn volumes(&self) -> HashMap<i64, (u64, u64)> {
        let open = self.entries.values().filter(|held| held.ended.is_none());
        open.filter_map(|held| {
            let volume = held.volume.as_ref()?;
            Some((held.row?, (volume.sent(), volume.received())))
        })
        .collect()
    }

    /// The database, which can often be read even where it can't be written.
    fn file(&mut self) -> Result<&mut File> {
        if self.file.is_none() {
            self.open()?;
        }
        self.file.as_mut().ok_or(LogError::Stopped)
    }

    fn open(&mut self) -> Result<()> {
        let mut file = File::open(&self.path)?;
        if self.series != Some(file.series()) {
            // The numbers of another log mean nothing in this one.
            for entry in self.entries.values_mut() {
                entry.row = None;
                entry.unwritten = true;
            }
        }
        let rows = self.entries.values().filter(|held| held.ended.is_none());
        let known = rows.filter_map(|held| held.row).collect();
        // spec: MSVC#connection-log
        file.lose_open(&known, (self.clock)())?;
        self.series = Some(file.series());
        self.file = Some(file);
        Ok(())
    }

    fn write(&mut self) -> Result<()> {
        self.file()?;
        match &mut self.file {
            Some(file) => file.write(&mut self.entries),
            None => Err(LogError::Stopped),
        }
    }

    /// Write what has yet to be.
    fn flush(&mut self) {
        match self.write() {
            Ok(()) => {
                if self.try_at.take().is_some() {
                    info!("the connection log can be written again");
                }
                if self.left_out > 0 {
                    let entries = std::mem::take(&mut self.left_out);
                    warn!(entries, "some connections are not in the connection log");
                }
                self.backoff.reset();
                self.settle();
                if let Err(error) = self.make_room() {
                    return self.fail(&error);
                }
                self.say();
            }
            Err(error) => self.fail(&error),
        }
    }

    /// Let go of what is in the log and will not change.
    fn settle(&mut self) {
        let now = (self.clock)();
        let (entries, before) = (&mut self.entries, self.counting.len());
        entries.retain(|_, held| held.unwritten || held.ended.is_none_or(|ended| ended > now));
        if before > 0 {
            self.counting.retain(|_, key| entries.contains_key(key));
        }
    }

    // spec: MPRC#connection-log-storage
    fn fail(&mut self, error: &LogError) {
        self.file = None;
        self.try_at = Some(Instant::now() + self.backoff.failed());
        let problem = format!("{}: {error}", self.path.display());
        self.stands.send_if_modified(|standing| {
            let is_new = standing.problem.as_ref() != Some(&problem);
            if is_new {
                error!("connections go on without being recorded: {problem}");
                standing.problem = Some(problem);
            }
            is_new
        });
    }

    /// Say how the log is, now that it works.
    fn say(&mut self) {
        let discards = self.file().and_then(|file| file.discards());
        let discards = match discards {
            Ok(discards) => discards,
            Err(error) => return self.fail(&error),
        };
        let now = Standing {
            problem: None,
            discards: Some(discards),
        };
        self.stands.send_if_modified(|standing| {
            let is_new = *standing != now;
            *standing = now;
            is_new
        });
    }

    /// Hold no more than so much of what is over. What is in the log already
    /// goes first, and of what can't be written, refusals.
    fn leave_out(&mut self) {
        while self.entries.len() > HELD {
            let mut over = self.entries.iter().filter(|(_, held)| held.ended.is_some());
            let written = over.clone().find(|(_, held)| !held.unwritten);
            let refused = || {
                over.clone()
                    .find(|(_, held)| held.state == ConnectionState::Refused)
            };
            let Some((&key, _)) = written.or_else(refused).or_else(|| over.next()) else {
                return;
            };
            if self.entries.remove(&key).is_some_and(|held| held.unwritten) {
                self.left_out += 1;
            }
        }
    }

    // spec: MSVC#connection-log
    fn discard(&mut self) {
        self.discard_at = Instant::now() + DISCARD_EVERY;
        let now = (self.clock)();
        let discarded = self.file().and_then(|file| file.discard_old(now));
        match discarded {
            Ok(0) => {}
            Ok(entries) => info!(
                entries,
                "discarded entries of the connection log that no backup holds, as they were old \
                 enough"
            ),
            Err(error) => self.fail(&error),
        }
    }

    // spec: MSVC#connection-log
    fn make_room(&mut self) -> Result<()> {
        let now = (self.clock)();
        let lost: Option<Discarded> = self.file()?.make_room(now)?;
        if let Some(Discarded { oldest, newest, .. }) = lost {
            warn!(
                %oldest, %newest,
                "discarded entries of the connection log that no backup holds, for want of space"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
