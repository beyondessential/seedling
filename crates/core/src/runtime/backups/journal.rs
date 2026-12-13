//! Staging the journal logs for `seedling-logs` snapshots.
//!
//! A follower reads every entry of the system journal that carries
//! `SEEDLING_APP` or `SEEDLING_INFRA` as it is written, and appends it to a
//! file per owner and UTC day in the open segment of the staging directory.
//! A run seals the open segment and snapshots every sealed one; once it
//! succeeds, the segments it held are removed. What is staged is bounded by
//! age and by disk pressure in the meantime.
//!
//! The staging directory holds `state.json` and `segments/<n>/`. The state
//! names each segment's files with their committed lengths, the segment being
//! appended to, and the cursor of the last staged entry. It is written after
//! the bytes it describes are synced, and on opening, the directory is made
//! to match it: what it does not name is removed, and a file longer than its
//! committed length is cut back to it, so that a crash between appending and
//! committing neither stages an entry twice nor loses one.

use std::{
    collections::BTreeMap,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use jiff::{SignedDuration, Timestamp, civil::Date, tz::TimeZone};
use parking_lot::Mutex;
use seedling_protocol::backups::Staging;
use serde::{Deserialize, Serialize};

use crate::{
    runtime::{
        canopy::link::{CanopyLink, Standing},
        db::DbHandle,
        faults, private_files,
        retry::RetryGate,
    },
    system::journal::{Followed, JournalExport, JournalSource, Owner, export},
};

// spec: BKP#staging-retention
/// How long staged entries are kept while the host is not enrolled.
pub const NOT_ENROLLED_LIMIT: SignedDuration = SignedDuration::from_hours(3 * 24);

// spec: BKP#staging-retention
/// How long staged entries are kept while the host is enrolled, or its
/// registration cannot be read.
pub const ENROLLED_LIMIT: SignedDuration = SignedDuration::from_hours(30 * 24);

// spec: BKP#staging-retention
/// The age below which disk pressure removes no entry.
pub const PRESSURE_FLOOR: SignedDuration = SignedDuration::from_hours(7 * 24);

// spec: BKP#staging-retention
/// The share of a filesystem, in percent, below which free space puts it
/// under pressure.
const PRESSURE_FREE_PERCENT: u64 = 10;

// spec: BKP#staging-retention
/// How often retention and pressure are checked.
const RETENTION_INTERVAL: Duration = Duration::from_secs(60);

// spec: BKP#journal-log-files
/// The first wait after a staging failure, doubling with each further one.
const RETRY_BASE: Duration = Duration::from_secs(1);

// spec: BKP#journal-log-files
/// The longest wait between staging attempts.
const RETRY_CAP: Duration = Duration::from_secs(60);

/// How long the follower may go without an entry for an attempt to count as
/// having succeeded with nothing to stage.
const QUIET: Duration = Duration::from_secs(2);

/// The most entries appended in one commit.
const BATCH: usize = 1000;

/// How long a batch gathers entries after its first, so steady logging is
/// committed a batch at a time rather than an entry at a time.
const BATCH_WINDOW: Duration = Duration::from_millis(250);

/// The space on a filesystem: how much unprivileged users may still use, and
/// its size, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub available: u64,
    pub total: u64,
}

/// Reads the space on the filesystem holding a path.
pub type SpaceProbe = Arc<dyn Fn(&Path) -> io::Result<Space> + Send + Sync>;

/// The wall clock, replaceable so retention is tested without waiting.
pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// What is committed of the staging directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    /// The journal's cursor for the last staged entry.
    cursor: Option<String>,
    /// When the journal recorded the last staged entry.
    last_recorded: Option<Timestamp>,
    /// The segment entries are appended to.
    open: u64,
    /// Each segment's files, by path within the segment, with their
    /// committed lengths.
    segments: BTreeMap<u64, BTreeMap<String, u64>>,
}

/// The staging directory and what is committed of it, held under one lock so
/// that appends, seals, releases and removals never interleave.
struct Store {
    dir: PathBuf,
    /// `None` until the state has been read, or while it cannot be.
    state: Option<State>,
}

/// What a run sealed: the segments up to `through`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seal {
    pub through: u64,
}

/// Why entries were removed before a backup held them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Removal {
    Age,
    Pressure,
}

/// The journal logs' staging.
pub struct JournalStaging {
    db: DbHandle,
    link: Arc<CanopyLink>,
    source: Arc<dyn JournalSource>,
    space: SpaceProbe,
    clock: Clock,
    store: Mutex<Store>,
    /// The latest staging failure, while staging is failing.
    error: Mutex<Option<String>>,
    /// Whether `log_staging_failed` may be held, as it may be from before a
    /// restart until an attempt first succeeds.
    fault_may_be_held: AtomicBool,
}

impl JournalStaging {
    pub fn new(
        db: DbHandle,
        link: Arc<CanopyLink>,
        source: Arc<dyn JournalSource>,
        dir: PathBuf,
        space: SpaceProbe,
        clock: Clock,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            link,
            source,
            space,
            clock,
            store: Mutex::new(Store { dir, state: None }),
            error: Mutex::new(None),
            fault_may_be_held: AtomicBool::new(true),
        })
    }

    fn now(&self) -> Timestamp {
        (self.clock)()
    }

    /// Start following the journal and keeping retention.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let staging = Arc::clone(self);
        tokio::spawn(async move {
            let retention = {
                let staging = Arc::clone(&staging);
                tokio::spawn(async move { staging.keep_retention().await })
            };
            staging.follow().await;
            retention.abort();
        })
    }

    // spec: BKP#journal-log-files
    /// Follow the journal logs and stage them, for as long as the runtime
    /// runs, retrying a failure after a back-off.
    async fn follow(self: &Arc<Self>) {
        let mut gate = RetryGate::new(RETRY_BASE, RETRY_CAP);
        loop {
            if !gate.should_attempt(Instant::now()) {
                tokio::time::sleep(gate.delay()).await;
            }
            match self.follow_once(&mut gate).await {
                Ok(()) => gate.record_success(),
                Err(e) => {
                    self.failed(&e);
                    gate.record_failure(Instant::now());
                }
            }
        }
    }

    /// One attempt at following, from the committed cursor, until it fails
    /// or the stream ends, recording each success in `gate`.
    async fn follow_once(self: &Arc<Self>, gate: &mut RetryGate) -> Result<(), String> {
        let after = self
            .blocking(|staging| staging.with_state(|_, state| Ok(state.cursor.clone())))
            .await?;
        let resumed_from = after.is_some();
        // Opening the journal can walk all of it on a first start.
        let source = Arc::clone(&self.source);
        let mut rx = tokio::task::spawn_blocking(move || source.follow(after))
            .await
            .map_err(|e| format!("staging stopped: {e}"))?
            .map_err(|e| format!("cannot read the journal: {e}"))?;
        let mut gap = false;
        loop {
            let first = match tokio::time::timeout(QUIET, rx.recv()).await {
                Err(_) => {
                    // Reading the journal works, and nothing is waiting.
                    self.succeeded(gate);
                    continue;
                }
                Ok(None) => return Err("the journal stopped being followed".to_owned()),
                Ok(Some(first)) => first,
            };
            let mut batch = Vec::new();
            let gathered_by = tokio::time::Instant::now() + BATCH_WINDOW;
            let mut next = Some(first);
            while let Some(followed) = next.take() {
                match followed {
                    Followed::Entry(entry) => batch.push(entry),
                    Followed::Gap if resumed_from => gap = true,
                    Followed::Gap => {}
                    Followed::Failed(e) => {
                        self.append(batch, gap).await?;
                        return Err(format!("cannot read the journal: {e}"));
                    }
                }
                if batch.len() < BATCH {
                    next = tokio::time::timeout_at(gathered_by, rx.recv())
                        .await
                        .ok()
                        .flatten();
                }
            }
            if !batch.is_empty() {
                self.append(batch, std::mem::take(&mut gap)).await?;
                self.succeeded(gate);
            }
        }
    }

    fn failed(&self, why: &str) {
        *self.error.lock() = Some(why.to_owned());
        self.fault_may_be_held.store(true, Ordering::SeqCst);
        let why = why.to_owned();
        self.db
            .call(move |db| faults::hold_log_staging_failed(db, &why));
    }

    fn succeeded(&self, gate: &mut RetryGate) {
        gate.record_success();
        self.error.lock().take();
        if self.fault_may_be_held.swap(false, Ordering::SeqCst) {
            self.db.call(faults::clear_log_staging_failed);
        }
    }

    /// Run `f` on a blocking thread, as file work can take long enough to
    /// hold up other tasks.
    async fn blocking<R: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Self) -> Result<R, String> + Send + 'static,
    ) -> Result<R, String> {
        let staging = Arc::clone(self);
        tokio::task::spawn_blocking(move || f(&staging))
            .await
            .map_err(|e| format!("staging stopped: {e}"))?
    }

    /// Append `batch` to the open segment and commit it. Where `gap`, the
    /// journal no longer held the entry following resumed after, and the
    /// entries between that one and the first of `batch` are lost.
    async fn append(self: &Arc<Self>, batch: Vec<JournalExport>, gap: bool) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let lost = self
            .blocking(move |staging| {
                staging.with_state(|dir, state| {
                    let lost = gap.then(|| (state.last_recorded, batch[0].recorded_at));
                    append(dir, state, &batch)?;
                    Ok(lost)
                })
            })
            .await?;
        // spec: BKP#journal-log-files
        if let Some((before, after)) = lost {
            let since = before.map_or_else(|| "an unknown time".to_owned(), |t| t.to_string());
            tracing::warn!(
                "the journal no longer held entries not yet staged, between {since} and {after}, which are lost"
            );
            let loss = format!("the journal dropped the entries between {since} and {after}");
            self.db
                .call(move |db| faults::record_logs_culled(db, &loss));
        }
        Ok(())
    }

    /// Run `f` on the committed state, reading it first where it has not
    /// been read. Where `f` fails, the state is read again before the next
    /// use, as recovery would read it after a crash: what `f` wrote or
    /// changed and did not commit is dropped, so a retry starts from what was
    /// committed rather than after what a failed attempt left behind.
    fn with_state<R>(
        &self,
        f: impl FnOnce(&Path, &mut State) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut store = self.store.lock();
        let Store { dir, state } = &mut *store;
        if state.is_none() {
            *state = Some(recover(dir)?);
        }
        let result = f(dir, state.as_mut().expect("the state was just read"));
        if result.is_err() {
            *state = None;
        }
        result
    }

    // spec: BKP#journal-log-files
    /// Seal the open segment and put every sealed segment's files, joined
    /// file by file in the order they were staged, under `into`, which
    /// exists. What `into` holds is fixed once this returns, whatever is
    /// removed from the staging directory afterwards.
    pub fn seal(&self, into: &Path) -> Result<Seal, String> {
        let through = self.with_state(|dir, state| {
            let through = state.open;
            state.open += 1;
            state.segments.entry(state.open).or_default();
            commit(dir, state)?;
            let merged = merge_sealed(dir, state, through)?;
            // Linked rather than copied: a sealed file is appended to only
            // when a later seal merges into it, once this run is over, and a
            // removal unlinks it or renames a cut copy over it, so a link
            // keeps what was staged as it was.
            for rel in state.segments[&merged].keys() {
                let from = segment_dir(dir, merged).join(rel);
                link_or_copy(&from, &into.join(rel))
                    .map_err(|e| format!("cannot stage {}: {e}", from.display()))?;
            }
            Ok(through)
        })?;
        Ok(Seal { through })
    }

    // spec: BKP#staging-retention
    /// Remove the segments up to `seal`'s, which a successful run's snapshot
    /// now holds.
    pub fn release(&self, seal: Seal) {
        let released = self.with_state(|dir, state| {
            let held: Vec<u64> = state
                .segments
                .range(..=seal.through)
                .map(|(n, _)| *n)
                .collect();
            for n in &held {
                state.segments.remove(n);
            }
            commit(dir, state)?;
            for n in held {
                let path = segment_dir(dir, n);
                if let Err(e) = remove_dir_if_present(&path) {
                    tracing::error!(
                        "cannot remove the staged journal logs at {}: {e}",
                        path.display()
                    );
                }
            }
            Ok(())
        });
        if let Err(e) = released {
            tracing::error!(
                "cannot remove the journal logs a backup now holds, which the next one carries again: {e}"
            );
        }
    }

    // spec: BKPM#status
    /// The oldest staged entry, the bytes staged and the latest staging
    /// failure.
    pub fn status(&self) -> Staging {
        let error = self.error.lock().clone();
        let figures = self.with_state(|dir, state| {
            let bytes = state.segments.values().flat_map(BTreeMap::values).sum();
            Ok((oldest_entry(dir, state)?, bytes))
        });
        match figures {
            Ok((oldest_entry, bytes)) => Staging {
                oldest_entry,
                bytes,
                error,
            },
            Err(e) => Staging {
                oldest_entry: None,
                bytes: 0,
                error: error.or(Some(e)),
            },
        }
    }

    // spec: BKP#staging-retention
    /// Apply the age limits and relieve disk pressure every interval.
    async fn keep_retention(self: Arc<Self>) {
        let mut interval = tokio::time::interval(RETENTION_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(e) = self.blocking(|staging| staging.retain()).await {
                tracing::error!("cannot remove expired journal logs from staging: {e}");
            }
        }
    }

    // spec: BKP#staging-retention
    /// Remove what is past the age limit for the host's standing, then the
    /// oldest entries while the filesystem is under pressure, down to the
    /// floor.
    pub fn retain(&self) -> Result<(), String> {
        let now = self.now();
        let limit = match self.link.standing() {
            Standing::NotEnrolled => NOT_ENROLLED_LIMIT,
            Standing::Enrolled(_) | Standing::Unreadable(_) => ENROLLED_LIMIT,
        };
        let mut losses = Vec::new();
        let retained = self.with_state(|dir, state| {
            remove_before(dir, state, hour_of(now - limit), Removal::Age, &mut losses)?;
            let floor = hour_of(now - PRESSURE_FLOOR);
            while self.under_pressure(dir)? {
                let Some(oldest) = oldest_day(state) else {
                    break;
                };
                let day_end = day_start(oldest.tomorrow().map_err(|e| e.to_string())?);
                let cutoff = day_end.min(floor);
                if !remove_before(dir, state, cutoff, Removal::Pressure, &mut losses)?
                    || cutoff < day_end
                {
                    break;
                }
            }
            Ok(())
        });
        // Removals made before a failure stand, as recovery finds them gone.
        let culled: Vec<String> = losses
            .into_iter()
            .filter(|(removal, _)| *removal == Removal::Pressure)
            .map(|(_, loss)| loss)
            .collect();
        if !culled.is_empty() {
            self.db.call(move |db| {
                for loss in culled {
                    faults::record_logs_culled(db, &loss);
                }
            });
        }
        retained
    }

    // spec: BKP#staging-retention
    fn under_pressure(&self, dir: &Path) -> Result<bool, String> {
        let space = (self.space)(dir)
            .map_err(|e| format!("cannot read the free space at {}: {e}", dir.display()))?;
        Ok(space.available.saturating_mul(100) < space.total.saturating_mul(PRESSURE_FREE_PERCENT))
    }
}

fn segment_dir(dir: &Path, n: u64) -> PathBuf {
    dir.join("segments").join(n.to_string())
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join("state.json")
}

// spec: BKP#journal-log-files
/// Where an entry of `owner` recorded on `date` is staged, within a segment.
fn staged_path(owner: &Owner, date: Date) -> String {
    match owner {
        Owner::App(app) => format!("apps/{}/{date}.export", app.name_component()),
        Owner::Infra(component) => format!("infra/{}/{date}.export", component.as_str()),
    }
}

/// The UTC day a staged file holds, from its path.
fn staged_day(rel: &str) -> Option<Date> {
    let name = rel.rsplit('/').next()?;
    name.strip_suffix(".export")?.parse().ok()
}

fn day_start(date: Date) -> Timestamp {
    TimeZone::UTC
        .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        .expect("a day starts at a time in UTC")
}

fn day_of(at: Timestamp) -> Date {
    TimeZone::UTC.to_datetime(at).date()
}

fn oldest_day(state: &State) -> Option<Date> {
    state
        .segments
        .values()
        .flat_map(BTreeMap::keys)
        .filter_map(|rel| staged_day(rel))
        .min()
}

/// Read the committed state of `dir` and make the directory match it.
// spec: BKP#journal-log-files
fn recover(dir: &Path) -> Result<State, String> {
    private_files::create_private_dir_all(dir)
        .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let path = state_path(dir);
    let mut state: State = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "the staging state at {} cannot be read: {e}",
                path.display()
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
        Err(e) => {
            return Err(format!(
                "the staging state at {} cannot be read: {e}",
                path.display()
            ));
        }
    };
    state.segments.entry(state.open).or_default();
    let before = state.clone();

    let segments = dir.join("segments");
    match std::fs::read_dir(&segments) {
        Ok(entries) => {
            for entry in entries {
                let entry =
                    entry.map_err(|e| format!("cannot read {}: {e}", segments.display()))?;
                let named = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u64>().ok())
                    .filter(|n| state.segments.contains_key(n));
                if named.is_none() {
                    remove_dir_if_present(&entry.path())
                        .map_err(|e| format!("cannot remove {}: {e}", entry.path().display()))?;
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot read {}: {e}", segments.display())),
    }

    for (n, files) in &mut state.segments {
        let seg = segment_dir(dir, *n);
        remove_unnamed(&seg, &seg, files)?;
        let mut missing = Vec::new();
        for (rel, committed) in files.iter_mut() {
            let path = seg.join(rel);
            match std::fs::metadata(&path) {
                // A removal cut the file and did not get to commit it.
                Ok(meta) if meta.len() <= *committed => *committed = meta.len(),
                // An append did not get to commit what it wrote. A file left
                // longer would have the next append written after it.
                Ok(_) => std::fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .and_then(|f| f.set_len(*committed))
                    .map_err(|e| {
                        format!(
                            "cannot cut {} back to what was committed: {e}",
                            path.display()
                        )
                    })?,
                Err(_) => missing.push(rel.clone()),
            }
        }
        for rel in missing {
            files.remove(&rel);
        }
    }
    if state != before {
        commit(dir, &state)?;
    }
    Ok(state)
}

/// Remove every file under `at` that `files` does not name by its path from
/// `seg`.
fn remove_unnamed(seg: &Path, at: &Path, files: &BTreeMap<String, u64>) -> Result<(), String> {
    let entries = match std::fs::read_dir(at) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", at.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", at.display()))?;
        let path = entry.path();
        let is_dir = entry
            .file_type()
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
            .is_dir();
        if is_dir {
            remove_unnamed(seg, &path, files)?;
            continue;
        }
        let rel = path
            .strip_prefix(seg)
            .ok()
            .and_then(Path::to_str)
            .map(str::to_owned);
        if !rel.is_some_and(|rel| files.contains_key(&rel)) {
            std::fs::remove_file(&path)
                .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Write `state` so that it survives a crash.
fn commit(dir: &Path, state: &State) -> Result<(), String> {
    let path = state_path(dir);
    let bytes = serde_json::to_vec(state).expect("the staging state serialises");
    private_files::write_private_file_durably(&path, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

// spec: BKP#journal-log-files
/// Append `batch` to the open segment, sync it, and commit it with the
/// cursor of its last entry.
fn append(dir: &Path, state: &mut State, batch: &[JournalExport]) -> Result<(), String> {
    let mut writer = SegmentWriter::new(dir, state.open);
    for entry in batch {
        writer.write(
            &staged_path(&entry.owner, day_of(entry.recorded_at)),
            &entry.data,
        )?;
    }
    let lengths = writer.finish()?;
    state
        .segments
        .entry(state.open)
        .or_default()
        .extend(lengths);
    let last = batch.last().expect("a batch is not empty");
    state.cursor = Some(last.cursor.clone());
    state.last_recorded = Some(last.recorded_at);
    commit(dir, state)
}

// spec: BKP#journal-log-files
/// Append every sealed segment up to `through` onto the oldest of them and
/// commit, so that a staged file is in one segment alone, and say which
/// segment that is. Only what was staged since the last seal is copied, as
/// earlier seals merged the rest.
fn merge_sealed(dir: &Path, state: &mut State, through: u64) -> Result<u64, String> {
    let sealed: Vec<u64> = state.segments.range(..=through).map(|(n, _)| *n).collect();
    let (&base, later) = sealed
        .split_first()
        .expect("the segment just sealed is staged");
    if later.is_empty() {
        return Ok(base);
    }
    let mut writer = SegmentWriter::new(dir, base);
    for n in later {
        for (rel, len) in &state.segments[n] {
            writer.copy(rel, &segment_dir(dir, *n).join(rel), *len)?;
        }
    }
    let lengths = writer.finish()?;
    for n in later {
        state.segments.remove(n);
    }
    state.segments.entry(base).or_default().extend(lengths);
    commit(dir, state)?;
    for n in later {
        let path = segment_dir(dir, *n);
        // Recovery removes a segment the state does not name.
        if let Err(e) = remove_dir_if_present(&path) {
            tracing::warn!("cannot remove the merged segment {}: {e}", path.display());
        }
    }
    Ok(base)
}

/// Appends to the files of one segment, then syncs them and the directories
/// made for them, so that their lengths can be committed.
struct SegmentWriter<'a> {
    dir: &'a Path,
    seg: PathBuf,
    written: BTreeMap<String, std::fs::File>,
    created_dirs: Vec<PathBuf>,
}

impl<'a> SegmentWriter<'a> {
    fn new(dir: &'a Path, n: u64) -> Self {
        Self {
            dir,
            seg: segment_dir(dir, n),
            written: BTreeMap::new(),
            created_dirs: Vec::new(),
        }
    }

    fn file(&mut self, rel: &str) -> Result<&mut std::fs::File, String> {
        if !self.written.contains_key(rel) {
            let path = self.seg.join(rel);
            let parent = path.parent().expect("a staged file is in a directory");
            if !parent.exists() {
                private_files::create_private_dir_all(parent)
                    .map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
                self.created_dirs.push(parent.to_path_buf());
            }
            let file = private_files::open_private_append(&path)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            self.written.insert(rel.to_owned(), file);
        }
        Ok(self.written.get_mut(rel).expect("opened above"))
    }

    fn write(&mut self, rel: &str, data: &[u8]) -> Result<(), String> {
        self.file(rel)?
            .write_all(data)
            .map_err(|e| format!("cannot write {}: {e}", self.seg.join(rel).display()))
    }

    /// Append the first `len` bytes of the file at `from`.
    fn copy(&mut self, rel: &str, from: &Path, len: u64) -> Result<(), String> {
        let input = std::fs::File::open(from)
            .map_err(|e| format!("cannot read {}: {e}", from.display()))?;
        let copied = io::copy(&mut io::Read::take(input, len), self.file(rel)?)
            .map_err(|e| format!("cannot write {}: {e}", self.seg.join(rel).display()))?;
        if copied != len {
            return Err(format!("{} is shorter than was staged", from.display()));
        }
        Ok(())
    }

    /// Sync what was written and say each file's length.
    fn finish(self) -> Result<Vec<(String, u64)>, String> {
        let mut lengths = Vec::new();
        for (rel, file) in self.written {
            let path = self.seg.join(&rel);
            file.sync_all()
                .map_err(|e| format!("cannot sync {}: {e}", path.display()))?;
            let len = file
                .metadata()
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?
                .len();
            if let Some(parent) = path.parent() {
                sync_dir(parent)?;
            }
            lengths.push((rel, len));
        }
        for created in self.created_dirs {
            let mut at = created.as_path();
            while let Some(parent) = at.parent() {
                sync_dir(parent)?;
                if parent == self.dir {
                    break;
                }
                at = parent;
            }
        }
        Ok(lengths)
    }
}

fn sync_dir(path: &Path) -> Result<(), String> {
    std::fs::File::open(path)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("cannot sync {}: {e}", path.display()))
}

// spec: BKP#staging-retention
/// Remove every staged entry recorded before `cutoff`, whole days at a time
/// and entry by entry within the day the cutoff falls in, recording each
/// loss in `losses`. Says whether anything was removed.
fn remove_before(
    dir: &Path,
    state: &mut State,
    cutoff: Timestamp,
    why: Removal,
    losses: &mut Vec<(Removal, String)>,
) -> Result<bool, String> {
    let cutoff_day = day_of(cutoff);
    let cutoff_us = u64::try_from(cutoff.as_microsecond()).unwrap_or(0);
    let mut removed_any = false;
    let mut changed = false;
    for (n, files) in &mut state.segments {
        let seg = segment_dir(dir, *n);
        let mut gone = Vec::new();
        for (rel, len) in files.iter_mut() {
            let Some(day) = staged_day(rel) else { continue };
            if day > cutoff_day {
                continue;
            }
            let path = seg.join(rel);
            // A file holds one day's entries, so a day before the cutoff's
            // is removed whole, reading no more than when it begins.
            if day < cutoff_day {
                let first = first_recorded(&path, *len)
                    .ok()
                    .flatten()
                    .map_or_else(|| day.to_string(), time_of);
                let last = format!("the end of {day}");
                std::fs::remove_file(&path)
                    .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
                log_removal(why, &path, &first, &last, losses);
                removed_any = true;
                changed = true;
                gone.push(rel.clone());
                continue;
            }
            let data =
                std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let spans = export::entries(&data).map_err(|e| format!("{}: {e}", path.display()))?;
            let (old, kept): (Vec<_>, Vec<_>) =
                spans.iter().partition(|s| s.realtime_us < cutoff_us);
            let times = old.iter().map(|s: &&export::EntrySpan| s.realtime_us);
            let (Some(first), Some(last)) = (times.clone().min(), times.max()) else {
                continue;
            };
            log_removal(why, &path, &time_of(first), &time_of(last), losses);
            removed_any = true;
            changed = true;
            if kept.is_empty() {
                std::fs::remove_file(&path)
                    .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
                gone.push(rel.clone());
                continue;
            }
            let mut cut = Vec::new();
            for span in &kept {
                cut.extend_from_slice(&data[span.start..span.end]);
            }
            private_files::write_private_file_durably(&path, &cut)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            *len = cut.len() as u64;
        }
        for rel in gone {
            files.remove(&rel);
        }
    }
    if changed {
        commit(dir, state)?;
    }
    Ok(removed_any)
}

// spec: BKP#staging-retention
fn log_removal(
    why: Removal,
    path: &Path,
    first: &str,
    last: &str,
    losses: &mut Vec<(Removal, String)>,
) {
    let reason = match why {
        Removal::Age => "past the age limit",
        Removal::Pressure => "to relieve disk pressure",
    };
    tracing::warn!(
        "removed the staged journal log entries recorded from {first} to {last} from {}, {reason}, before a backup held them",
        path.display()
    );
    losses.push((
        why,
        format!("entries recorded from {first} to {last} were removed {reason}"),
    ));
}

/// The start of the hour `at` falls in. Retention's cutoffs move an hour at a
/// time, so the day file a cutoff falls in is cut at most hourly rather than
/// on every pass; an earlier cutoff keeps entries longer, never shorter.
fn hour_of(at: Timestamp) -> Timestamp {
    Timestamp::from_second(at.as_second() - at.as_second().rem_euclid(3600)).unwrap_or(at)
}

/// A time given in microseconds since the Unix epoch, as text.
fn time_of(us: u64) -> String {
    Timestamp::from_microsecond(i64::try_from(us).unwrap_or(i64::MAX))
        .map_or_else(|_| us.to_string(), |t| t.to_string())
}

/// When the journal recorded the oldest staged entry.
fn oldest_entry(dir: &Path, state: &State) -> Result<Option<Timestamp>, String> {
    let Some(day) = oldest_day(state) else {
        return Ok(None);
    };
    let mut oldest: Option<u64> = None;
    for (n, files) in &state.segments {
        for (rel, len) in files.iter().filter(|(rel, _)| staged_day(rel) == Some(day)) {
            let path = segment_dir(dir, *n).join(rel);
            let first =
                first_recorded(&path, *len).map_err(|e| format!("{}: {e}", path.display()))?;
            oldest = oldest.into_iter().chain(first).min();
        }
    }
    Ok(oldest.and_then(|us| Timestamp::from_microsecond(i64::try_from(us).ok()?).ok()))
}

/// When the journal recorded the first entry of the staged file at `path`,
/// whose committed length is `len`, reading no more of it than that entry
/// needs.
fn first_recorded(path: &Path, len: u64) -> Result<Option<u64>, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read it: {e}"))?;
    let mut data = Vec::new();
    let mut want: u64 = 64 * 1024;
    loop {
        let read = (&file)
            .take(want - data.len() as u64)
            .read_to_end(&mut data)
            .map_err(|e| format!("cannot read it: {e}"))?;
        if let Some(first) = export::first_recorded(&data) {
            return first.map(Some);
        }
        if read == 0 || data.len() as u64 >= len {
            return if data.is_empty() {
                Ok(None)
            } else {
                Err("it does not begin with a whole journal export entry".to_owned())
            };
        }
        want *= 2;
    }
}

/// Link `from` to `to`, or copy it where it cannot be linked.
fn link_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        private_files::create_private_dir_all(parent)?;
    }
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ())
}

fn remove_dir_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    impl JournalStaging {
        /// Stage `batch` as the follower would.
        pub(crate) fn stage_now(&self, batch: &[JournalExport]) -> Result<(), String> {
            self.with_state(|dir, state| append(dir, state, batch))
        }
    }

    /// An entry of `owner` recorded at `at`, whose message is `message`.
    pub(crate) fn entry(owner: Owner, at: &str, message: &str) -> JournalExport {
        let recorded_at: Timestamp = at.parse().unwrap();
        let cursor = format!("c-{}-{message}", recorded_at.as_microsecond());
        let mut data = Vec::new();
        export::write_field(&mut data, b"__CURSOR", cursor.as_bytes());
        export::write_field(
            &mut data,
            export::REALTIME_FIELD.as_bytes(),
            recorded_at.as_microsecond().to_string().as_bytes(),
        );
        export::write_field(&mut data, b"MESSAGE", message.as_bytes());
        export::end_entry(&mut data);
        JournalExport {
            cursor,
            recorded_at,
            owner,
            data,
        }
    }

    /// A probe for a filesystem with plenty of space.
    pub fn roomy() -> SpaceProbe {
        Arc::new(|_| {
            Ok(Space {
                available: 1 << 40,
                total: 1 << 41,
            })
        })
    }
}

#[cfg(test)]
mod tests;
