//! Keeping a named tmpfs volume's directory in line with the app's current
//! declared writes for it.
//!
//! Each named tmpfs volume's directory has an applied write record beside it,
//! in a sibling root of the tmpfs volumes root, holding keyed digests of what
//! the runtime last wrote at each declared path. A pass compares each path
//! with the record to tell the runtime's writes from the app's own, so a
//! change to the declared writes reaches the files the app left alone and
//! leaves the ones it changed.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use snafu::{OptionExt, ResultExt, Snafu};

use crate::{
    runtime::secrets::Cipher,
    system::volume_store::{
        ConfinedEntry, ConfinedPath, ConfinedWriteError, DeclaredWrites, RmdirOutcome, VolumeOwner,
        VolumeStore, owned_dir_async,
    },
};

/// The name of the root the records are kept in, beside the tmpfs volumes
/// root.
pub const RECORDS_DIR_NAME: &str = "tmpfs-records";

/// The delay before the first pass after a failed one.
// spec: ACTU#failed-passes
const FIRST_RETRY: Duration = Duration::from_secs(30);

/// The longest delay between failed passes.
// spec: ACTU#failed-passes
const MAX_RETRY: Duration = Duration::from_secs(600);

#[derive(Debug, Snafu)]
pub enum TmpfsWriteError {
    #[snafu(display("declared write path {path:?} does not stay beneath the volume"))]
    BadPath { path: String },
    #[snafu(display("cannot digest the declared writes: {source}"))]
    Digest {
        source: crate::runtime::secrets::Error,
    },
    #[snafu(display("{source}"))]
    Confined { source: ConfinedWriteError },
    #[snafu(display("cannot commit the applied write record {path:?}: {source}"))]
    Commit {
        path: PathBuf,
        source: std::io::Error,
    },
    #[snafu(display("cannot remove the stale applied write record {path:?}: {source}"))]
    Forget {
        path: PathBuf,
        source: std::io::Error,
    },
    #[snafu(display("the applied write record {path:?} cannot be read: {reason}"))]
    RecordUnreadable { path: PathBuf, reason: String },
    #[snafu(display("cannot create or remove the volume's directory {path:?}: {source}"))]
    Directory {
        path: PathBuf,
        source: std::io::Error,
    },
    #[snafu(display("declared write {path} cannot be applied: {why}"))]
    Conflict { path: String, why: &'static str },
}

impl TmpfsWriteError {
    /// The error with `sensitive` masked in it. With no sensitive values to
    /// mask, a declared path is left out, as it can carry one.
    // spec: SEC#withheld-values
    pub fn describe(&self, sensitive: Option<&crate::runtime::redact::SensitiveValues>) -> String {
        match (sensitive, self) {
            (Some(sensitive), _) => sensitive.mask(&self.to_string()).into_owned(),
            (None, Self::BadPath { .. }) => {
                "a declared write path does not stay beneath the volume".to_owned()
            }
            (None, Self::Conflict { why, .. }) => {
                format!("a declared write cannot be applied: {why}")
            }
            (None, Self::Confined { .. }) => {
                "a declared write could not be applied within the volume".to_owned()
            }
            (None, _) => self.to_string(),
        }
    }
}

/// The root the records of the volumes in `volumes_root` are kept in, beside
/// it rather than in it, so nothing that looks through the volumes root
/// takes a record for a volume.
// spec: ACTU#applied-write-record
pub fn records_root(volumes_root: &Path) -> PathBuf {
    volumes_root.with_file_name(RECORDS_DIR_NAME)
}

/// The record of a directory's applied writes, in the records root beside
/// the root `volume_dir` is in.
// spec: ACTU#applied-write-record
pub fn record_path(volume_dir: &Path) -> PathBuf {
    let root = volume_dir.parent().unwrap_or(Path::new(""));
    let name = volume_dir.file_name().unwrap_or_default();
    records_root(root).join(name)
}

fn digest(cipher: &Cipher, bytes: &[u8]) -> Result<String, TmpfsWriteError> {
    let digest = cipher.volume_write_digest(bytes).context(DigestSnafu)?;
    Ok(hex::encode(digest.as_bytes()))
}

struct Write {
    path: ConfinedPath,
    contents: Bytes,
    digest: String,
}

impl Write {
    fn applied(&self) -> Applied {
        Applied {
            digest: self.digest.clone(),
            len: self.contents.len() as u64,
        }
    }
}

/// A volume's declared writes as a pass applies them: for each path, the
/// last write the script declared to it, in the order of those writes, with
/// the digest of its contents; the owner they are written as; and the digest
/// of the set as a whole, owner included.
// spec: ACTU#bringing-a-directory-in-line
pub struct Writes {
    entries: Vec<Write>,
    owner: VolumeOwner,
    set: String,
    /// Each path the writes name, as a record names it.
    named: HashSet<String>,
    /// Each directory some write lies beneath.
    above: HashSet<ConfinedPath>,
}

impl Writes {
    pub fn new(cipher: &Cipher, declared: &DeclaredWrites) -> Result<Self, TmpfsWriteError> {
        let mut resolved = Vec::with_capacity(declared.files.len());
        let mut last = HashMap::new();
        for (i, (path, contents)) in declared.files.iter().enumerate() {
            let path = ConfinedPath::normalise(path).context(BadPathSnafu { path })?;
            last.insert(path.clone(), i);
            resolved.push((path, contents));
        }
        let mut entries = Vec::with_capacity(last.len());
        // spec: ACTU#volume-ownership — the owner is part of the set, so a
        // change of owner alone leaves the directory not in line.
        let owner = declared.owner;
        let mut canonical = Vec::new();
        canonical.extend_from_slice(&owner.uid.to_be_bytes());
        canonical.extend_from_slice(&owner.gid.to_be_bytes());
        for (i, (path, contents)) in resolved.into_iter().enumerate() {
            if last.get(&path) != Some(&i) {
                continue;
            }
            let digest = digest(cipher, contents)?;
            let name = path.to_string();
            canonical.extend_from_slice(&(name.len() as u64).to_be_bytes());
            canonical.extend_from_slice(name.as_bytes());
            canonical.extend_from_slice(digest.as_bytes());
            entries.push(Write {
                path,
                contents: contents.clone(),
                digest,
            });
        }
        let set = digest(cipher, &canonical)?;
        let named = entries.iter().map(|w| w.path.to_string()).collect();
        let above = entries.iter().flat_map(|w| w.path.ancestors()).collect();
        Ok(Self {
            entries,
            owner,
            set,
            named,
            above,
        })
    }

    /// The digest of the set of writes, which a directory's record names once
    /// a pass over them has completed.
    pub fn set_digest(&self) -> &str {
        &self.set
    }

    fn names(&self, path: &str) -> bool {
        self.named.contains(path)
    }

    fn lies_beneath(&self, dir: &ConfinedPath) -> bool {
        self.above.contains(dir)
    }
}

/// What the runtime last applied to a named tmpfs volume's directory.
///
/// A record outlives the daemon that wrote it, so a field it does not know
/// is ignored and a field it adds reads as its default when absent.
// spec: ACTU#applied-write-record
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The digest of the set of writes the directory was last brought in
    /// line with.
    set: Option<String>,
    /// What the runtime last wrote at each path, or last found there holding
    /// its declared contents.
    files: BTreeMap<String, Applied>,
    /// The directories the runtime created on the way to a declared path.
    dirs: BTreeSet<String>,
    /// What a pass is about to write at each path, noted before it writes
    /// any, so a file it wrote and did not get to record is still known as
    /// its own.
    #[serde(default)]
    pending: BTreeMap<String, Applied>,
}

/// The digest and size of the contents the runtime applied at a path. The
/// size lets a pass leave unread a file that cannot hold them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Applied {
    digest: String,
    len: u64,
}

/// A record as read back: missing and unreadable are kept apart, so a record
/// that could not be read is never taken for one that is not there.
// spec: ACTU#applied-write-record
pub enum Loaded {
    Missing,
    Unreadable(String),
    Present(Record),
}

pub async fn load(path: &Path) -> Loaded {
    match tokio::fs::read(path).await {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(record) => Loaded::Present(record),
            Err(e) => Loaded::Unreadable(e.to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::Missing,
        Err(e) => Loaded::Unreadable(e.to_string()),
    }
}

/// Replace the record at `path` with `record` in one step.
async fn commit(path: &Path, record: &Record) -> Result<(), TmpfsWriteError> {
    let context = || CommitSnafu {
        path: path.to_path_buf(),
    };
    let bytes = serde_json::to_vec(record)
        .map_err(std::io::Error::other)
        .with_context(|_| context())?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|_| context())?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // A name made fresh for each commit and created exclusively, so staging
    // never opens or follows anything already there.
    let (staging, mut file) = loop {
        let staging = path.with_file_name(format!(".{name}.{:016x}", rand::random::<u64>()));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // The record names each declared path, which can carry a sensitive
        // value, so it is the daemon's alone.
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&staging).await {
            Ok(file) => break (staging, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|_| context()),
        }
    };
    let written = async {
        tokio::io::AsyncWriteExt::write_all(&mut file, &bytes).await?;
        // Completes the write before the rename publishes the file.
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        drop(file);
        tokio::fs::rename(&staging, path).await
    }
    .await;
    if written.is_err() {
        let _ = tokio::fs::remove_file(&staging).await;
    }
    written.with_context(|_| context())
}

/// Remove the record at `path`, if there is one.
pub async fn forget(path: &Path) -> std::io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// When a pass commits its record: after each change, for a directory that
/// already counts as seeded, or once at the end, for one being created.
#[derive(Clone, Copy)]
enum Commit {
    EachStep,
    AtEnd,
}

/// The declared paths a pass left holding contents other than their
/// declared ones.
#[derive(Debug, Default)]
pub struct PassReport {
    pub withheld: Vec<ConfinedPath>,
}

/// What a pass does with a declared path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// It already holds its declared contents.
    Holding,
    /// It holds the runtime's write, or nothing where the record holds
    /// nothing, so it takes its declared contents.
    Replace,
    /// It is the app's.
    Leave,
}

struct Pass<'a> {
    store: &'a VolumeStore,
    cipher: &'a Cipher,
    dir: &'a Path,
    record_path: &'a Path,
    commit: Commit,
}

impl Pass<'_> {
    async fn checkpoint(&self, record: &Record) -> Result<(), TmpfsWriteError> {
        match self.commit {
            Commit::EachStep => commit(self.record_path, record).await,
            Commit::AtEnd => Ok(()),
        }
    }

    /// What `path` holds, reading a regular file only where its size is one
    /// of `sizes`.
    async fn inspect(
        &self,
        path: &ConfinedPath,
        sizes: &[u64],
    ) -> Result<ConfinedEntry, TmpfsWriteError> {
        self.store
            .inspect_confined(self.dir, path, sizes)
            .await
            .context(ConfinedSnafu)
    }

    // spec: ACTU#bringing-a-directory-in-line
    async fn run(
        &self,
        record: &mut Record,
        writes: &Writes,
    ) -> Result<PassReport, TmpfsWriteError> {
        // spec: ACTU#volume-ownership
        self.store
            .own_root(self.dir, writes.owner)
            .await
            .context(ConfinedSnafu)?;
        self.settle_pending(record).await?;
        self.delete_dropped(record, writes).await?;
        self.remove_unneeded_dirs(record, writes).await?;
        self.own_dirs(record, writes.owner).await?;
        let report = self.write(record, writes).await?;
        // A creation that left a write out fails, and must leave no record
        // naming the set behind it.
        if matches!(self.commit, Commit::AtEnd) && !report.withheld.is_empty() {
            return Ok(report);
        }
        // spec: ACTU#in-line
        record.set = Some(writes.set.clone());
        commit(self.record_path, record).await?;
        Ok(report)
    }

    /// Record as the runtime's each path holding the contents an earlier pass
    /// noted for it and stopped before recording, and drop every note.
    // spec: ACTU#bringing-a-directory-in-line
    async fn settle_pending(&self, record: &mut Record) -> Result<(), TmpfsWriteError> {
        for (name, noted) in std::mem::take(&mut record.pending) {
            if let Some(path) = ConfinedPath::normalise(&name)
                && let ConfinedEntry::File(held) = self.inspect(&path, &[noted.len]).await?
                && digest(self.cipher, &held)? == noted.digest
            {
                record.files.insert(name, noted);
            }
        }
        Ok(())
    }

    /// Delete each path the record holds a digest for and the writes no
    /// longer name, where it still holds the runtime's write, and forget it.
    async fn delete_dropped(
        &self,
        record: &mut Record,
        writes: &Writes,
    ) -> Result<(), TmpfsWriteError> {
        let dropped: Vec<(String, Applied)> = record
            .files
            .iter()
            .filter(|(path, _)| !writes.names(path))
            .map(|(path, applied)| (path.clone(), applied.clone()))
            .collect();
        for (name, recorded) in dropped {
            if let Some(path) = ConfinedPath::normalise(&name)
                && let ConfinedEntry::File(held) = self.inspect(&path, &[recorded.len]).await?
                && digest(self.cipher, &held)? == recorded.digest
            {
                self.store
                    .unlink_confined(self.dir, &path)
                    .await
                    .context(ConfinedSnafu)?;
            }
            record.files.remove(&name);
        }
        // Deleted before they are forgotten, so a pass that stops between the
        // two finds the entries again and nothing at their paths.
        self.checkpoint(record).await
    }

    /// Remove each directory the runtime created that holds nothing and has
    /// no declared path beneath it, the deepest first.
    async fn remove_unneeded_dirs(
        &self,
        record: &mut Record,
        writes: &Writes,
    ) -> Result<(), TmpfsWriteError> {
        let mut dirs: Vec<String> = record.dirs.iter().cloned().collect();
        dirs.sort_by_key(|name| std::cmp::Reverse(name.matches('/').count()));
        for name in dirs {
            let Some(path) = ConfinedPath::normalise(&name) else {
                record.dirs.remove(&name);
                continue;
            };
            if writes.lies_beneath(&path) {
                continue;
            }
            match self
                .store
                .rmdir_confined(self.dir, &path)
                .await
                .context(ConfinedSnafu)?
            {
                RmdirOutcome::NotEmpty => {}
                RmdirOutcome::Removed | RmdirOutcome::NotADirectory => {
                    record.dirs.remove(&name);
                }
            }
        }
        self.checkpoint(record).await
    }

    /// Give each directory the record names the volume's owner, wherever one
    /// is still there.
    // spec: ACTU#volume-ownership
    async fn own_dirs(&self, record: &Record, owner: VolumeOwner) -> Result<(), TmpfsWriteError> {
        for name in &record.dirs {
            if let Some(path) = ConfinedPath::normalise(name) {
                self.own(&path, owner).await?;
            }
        }
        Ok(())
    }

    /// Give the regular file or directory at `path` the volume's owner, where
    /// one is there.
    async fn own(&self, path: &ConfinedPath, owner: VolumeOwner) -> Result<(), TmpfsWriteError> {
        self.store
            .own_confined(self.dir, path, owner)
            .await
            .context(ConfinedSnafu)?;
        Ok(())
    }

    /// Whether `write` replaces what its path holds, given what the record
    /// holds for the path.
    async fn decide(
        &self,
        write: &Write,
        recorded: Option<&Applied>,
    ) -> Result<Decision, TmpfsWriteError> {
        let sizes: Vec<u64> = std::iter::once(write.contents.len() as u64)
            .chain(recorded.map(|r| r.len))
            .collect();
        Ok(match self.inspect(&write.path, &sizes).await? {
            ConfinedEntry::File(held) => {
                let held = digest(self.cipher, &held)?;
                if held == write.digest {
                    Decision::Holding
                } else if recorded.is_some_and(|r| r.digest == held) {
                    Decision::Replace
                } else {
                    Decision::Leave
                }
            }
            ConfinedEntry::Absent if recorded.is_none() => Decision::Replace,
            // Holding neither the declared contents nor the recorded ones,
            // which are of other sizes, or nothing where something was
            // recorded.
            ConfinedEntry::Absent
            | ConfinedEntry::FileOfOtherSize
            | ConfinedEntry::Directory
            | ConfinedEntry::Other
            | ConfinedEntry::BeneathNonDirectory => Decision::Leave,
        })
    }

    async fn write(
        &self,
        record: &mut Record,
        writes: &Writes,
    ) -> Result<PassReport, TmpfsWriteError> {
        let mut report = PassReport::default();
        let mut to_write = Vec::new();
        for write in &writes.entries {
            let name = write.path.to_string();
            match self.decide(write, record.files.get(&name)).await? {
                // Already holding its declared contents, whoever wrote them,
                // so a later change still reaches it.
                Decision::Holding => {
                    // spec: ACTU#volume-ownership
                    self.own(&write.path, writes.owner).await?;
                    record.files.insert(name, write.applied());
                }
                Decision::Replace => {
                    self.note_parents(record, &write.path).await?;
                    record.pending.insert(name, write.applied());
                    to_write.push(write);
                }
                Decision::Leave => report.withheld.push(write.path.clone()),
            }
        }
        // spec: ACTU#bringing-a-directory-in-line
        // Noted before any is written, so a pass that stops part way finds
        // what it wrote and records it then.
        self.checkpoint(record).await?;
        for write in to_write {
            let name = write.path.to_string();
            // Looked at again, as what was there may have changed since, and
            // an earlier write may have put a directory or a file in its way.
            let still = self.decide(write, record.files.get(&name)).await?;
            if still == Decision::Holding {
                self.own(&write.path, writes.owner).await?;
                record.pending.remove(&name);
                record.files.insert(name, write.applied());
                continue;
            }
            if still != Decision::Replace
                || !self.make_parents(record, &write.path, writes.owner).await?
            {
                record.pending.remove(&name);
                report.withheld.push(write.path.clone());
                continue;
            }
            self.store
                .replace_confined(self.dir, &write.path, &write.contents, writes.owner)
                .await
                .context(ConfinedSnafu)?;
            record.pending.remove(&name);
            record.files.insert(name, write.applied());
        }
        Ok(report)
    }

    /// Record each missing directory above `path`, up to anything in the way,
    /// for [`Self::make_parents`] to create.
    async fn note_parents(
        &self,
        record: &mut Record,
        path: &ConfinedPath,
    ) -> Result<(), TmpfsWriteError> {
        for dir in path.ancestors() {
            match self.inspect(&dir, &[]).await? {
                ConfinedEntry::Directory => {}
                ConfinedEntry::Absent => {
                    record.dirs.insert(dir.to_string());
                }
                ConfinedEntry::File(_)
                | ConfinedEntry::FileOfOtherSize
                | ConfinedEntry::Other
                | ConfinedEntry::BeneathNonDirectory => break,
            }
        }
        Ok(())
    }

    /// Create each missing directory above `path`, recording each before
    /// creating it. False when something other than a directory is in the
    /// way.
    async fn make_parents(
        &self,
        record: &mut Record,
        path: &ConfinedPath,
        owner: VolumeOwner,
    ) -> Result<bool, TmpfsWriteError> {
        for dir in path.ancestors() {
            match self.inspect(&dir, &[]).await? {
                ConfinedEntry::Directory => {}
                ConfinedEntry::Absent => {
                    if record.dirs.insert(dir.to_string()) {
                        self.checkpoint(record).await?;
                    }
                    self.store
                        .mkdir_confined(self.dir, &dir, owner)
                        .await
                        .context(ConfinedSnafu)?;
                }
                ConfinedEntry::File(_)
                | ConfinedEntry::FileOfOtherSize
                | ConfinedEntry::Other
                | ConfinedEntry::BeneathNonDirectory => return Ok(false),
            }
        }
        Ok(true)
    }
}

async fn remove_dir(path: &Path) -> Result<(), TmpfsWriteError> {
    match tokio::fs::remove_dir_all(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context(DirectorySnafu {
            path: path.to_path_buf(),
        }),
        _ => Ok(()),
    }
}

/// Create a named tmpfs volume's directory, seed it with `writes` and commit
/// its record, as one step. The caller holds the creation hold and has
/// found nothing at `volume_dir`. False when something outside the runtime
/// made the directory first, which is then not seeded here.
// spec: ACTU#volume-creation-and-seeding
// spec: ACTU#applied-write-record
async fn create_held(
    store: &VolumeStore,
    cipher: &Cipher,
    volume_dir: &Path,
    writes: &Writes,
) -> Result<bool, TmpfsWriteError> {
    let record_path = record_path(volume_dir);
    // A record left by an earlier directory of the same volume says nothing
    // about this one.
    forget(&record_path).await.context(ForgetSnafu {
        path: record_path.clone(),
    })?;
    if let Some(parent) = volume_dir.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .context(DirectorySnafu { path: parent })?;
    }
    match tokio::fs::create_dir(volume_dir).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => {
            return Err(e).context(DirectorySnafu {
                path: volume_dir.to_path_buf(),
            });
        }
    }
    let pass = Pass {
        store,
        cipher,
        dir: volume_dir,
        record_path: &record_path,
        commit: Commit::AtEnd,
    };
    let seeded = match pass.run(&mut Record::default(), writes).await {
        // A write left out of an empty directory is one declared as a file
        // where another needs a directory, whichever of the two was declared
        // first.
        Ok(report) => match report.withheld.first() {
            None => Ok(()),
            Some(path) => Err(TmpfsWriteError::Conflict {
                path: path.to_string(),
                why: if writes.lies_beneath(path) {
                    "other declared writes lie beneath it"
                } else {
                    "it lies beneath another declared write"
                },
            }),
        },
        Err(e) => Err(e),
    };
    if let Err(e) = seeded {
        if let Err(cleanup) = remove_dir(volume_dir).await {
            tracing::error!(
                path = %volume_dir.display(),
                "seeding failed and the directory it created could not be removed, \
                 so the volume will stay unseeded: {cleanup}"
            );
        }
        let _ = forget(&record_path).await;
        return Err(e);
    }
    Ok(true)
}

/// Create a named tmpfs volume's directory if it is absent, seeding it with
/// `declared` and committing its record. Returns whether this call created
/// it.
///
/// A directory found present is left as it is: one with no record for the
/// reconciler's pass to adopt, and one whose record cannot be read for it to
/// report.
// spec: ACTU#volume-creation-and-seeding
// spec: ACTU#applied-write-record
pub async fn ensure_dir(
    store: &VolumeStore,
    cipher: &Cipher,
    volume_dir: &Path,
    declared: &DeclaredWrites,
) -> Result<bool, TmpfsWriteError> {
    let _creating = store.hold_creation(volume_dir).await;
    // spec: ACTU#storage-confinement
    if owned_dir_async(volume_dir).await.context(DirectorySnafu {
        path: volume_dir.to_path_buf(),
    })? {
        return Ok(false);
    }
    let writes = Writes::new(cipher, declared)?;
    create_held(store, cipher, volume_dir, &writes).await
}

/// Each named tmpfs volume `def` declares, by its directory name, with its
/// declared writes.
pub fn named_tmpfs_volumes(
    app: &seedling_protocol::names::AppName,
    def: &crate::defs::app::AppDef,
) -> Vec<(String, DeclaredWrites)> {
    def.resources
        .values()
        .filter_map(|resource| match resource {
            crate::defs::resource::Resource::Volume(vol) => {
                let name = vol.name.as_ref()?;
                let def = vol.def.lock();
                def.tmpfs.then(|| {
                    (
                        crate::runtime::identity::VolumeName::for_app(app.as_str(), name.as_str())
                            .as_str()
                            .to_owned(),
                        def.declared(),
                    )
                })
            }
            _ => None,
        })
        .collect()
}

/// Whether every named tmpfs volume `def` declares whose directory exists is
/// in line with its writes there. False when that cannot be told.
// spec: GRUN#initiating-runs
pub async fn all_in_line(
    volumes: &TmpfsVolumes,
    app: &seedling_protocol::names::AppName,
    def: &crate::defs::app::AppDef,
) -> Result<bool, TmpfsWriteError> {
    for (name, declared) in named_tmpfs_volumes(app, def) {
        let dir = volumes.volume_path(&name);
        if !owned_dir_async(&dir)
            .await
            .context(DirectorySnafu { path: dir.clone() })?
        {
            continue;
        }
        let writes = volumes.writes(&name, &declared)?;
        match standing(&dir, Some(writes.set_digest())).await {
            Standing::Absent | Standing::InLine => {}
            Standing::NotInLine | Standing::Unknown(_) => return Ok(false),
        }
    }
    Ok(true)
}

/// What a pass over a directory found and did.
#[derive(Debug)]
pub enum PassOutcome {
    /// The directory does not exist.
    Absent,
    /// The record already names the writes.
    AlreadyInLine,
    Completed(PassReport),
}

/// Bring a named tmpfs volume's existing directory in line with `writes`.
// spec: ACTU#tmpfs-declared-write-changes
pub async fn update(
    store: &VolumeStore,
    cipher: &Cipher,
    volume_dir: &Path,
    writes: &Writes,
) -> Result<PassOutcome, TmpfsWriteError> {
    let _creating = store.hold_creation(volume_dir).await;
    // spec: ACTU#storage-confinement
    if !owned_dir_async(volume_dir).await.context(DirectorySnafu {
        path: volume_dir.to_path_buf(),
    })? {
        return Ok(PassOutcome::Absent);
    }
    let record_path = record_path(volume_dir);
    let mut record = match load(&record_path).await {
        // spec: ACTU#applied-write-record
        // Adopted as it stands: a pass from a record holding nothing takes
        // only paths already holding their declared contents, or nothing.
        Loaded::Missing => Record::default(),
        Loaded::Unreadable(reason) => {
            return RecordUnreadableSnafu {
                path: record_path,
                reason,
            }
            .fail();
        }
        Loaded::Present(record) => record,
    };
    if record.set.as_deref() == Some(writes.set_digest()) {
        return Ok(PassOutcome::AlreadyInLine);
    }
    // The record names no set from before the first change until the pass
    // completes, so a pass that stops part way leaves it not in line.
    record.set = None;
    commit(&record_path, &record).await?;
    let pass = Pass {
        store,
        cipher,
        dir: volume_dir,
        record_path: &record_path,
        commit: Commit::EachStep,
    };
    pass.run(&mut record, writes)
        .await
        .map(PassOutcome::Completed)
}

/// Remove a named tmpfs volume's record, once its directory is gone.
// spec: ACTU#applied-write-record
pub async fn forget_dir(volume_dir: &Path) -> std::io::Result<()> {
    forget(&record_path(volume_dir)).await
}

/// Where a directory stands against a set of writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Absent,
    InLine,
    NotInLine,
    /// The record could not be read, or the writes to compare it with are
    /// not known.
    Unknown(String),
}

/// Where `volume_dir` stands against the set of writes `target` digests.
// spec: ACTU#in-line
pub async fn standing(volume_dir: &Path, target: Option<&str>) -> Standing {
    match owned_dir_async(volume_dir).await {
        Ok(false) => return Standing::Absent,
        Ok(true) => {}
        Err(e) => return Standing::Unknown(e.to_string()),
    }
    let Some(target) = target else {
        return Standing::Unknown("the app's current declared writes are not known".into());
    };
    match load(&record_path(volume_dir)).await {
        Loaded::Missing => Standing::NotInLine,
        Loaded::Unreadable(reason) => Standing::Unknown(reason),
        Loaded::Present(record) if record.set.as_deref() == Some(target) => Standing::InLine,
        Loaded::Present(_) => Standing::NotInLine,
    }
}

/// A named tmpfs volume's current declared writes, as the app's definition
/// was last evaluated, with the app's sensitive values for masking what a
/// pass reports.
#[derive(Clone)]
pub struct Target {
    pub writes: Arc<Writes>,
    pub sensitive: crate::runtime::redact::SensitiveValues,
}

struct Backoff {
    failures: u32,
    next: Instant,
    set: String,
}

/// What the runtime holds in memory about its named tmpfs volumes: the
/// app's current writes for each, by the volume's directory name, and the
/// delay before each volume's next pass after a failure.
pub struct TmpfsVolumes {
    cipher: Arc<Cipher>,
    root: PathBuf,
    targets: Mutex<HashMap<String, Target>>,
    backoff: Mutex<HashMap<String, Backoff>>,
    /// The writes last digested for each volume, so an unchanged definition
    /// is not digested again.
    digested: Mutex<HashMap<String, Digested>>,
}

/// A volume's writes, with the declarations they were digested from.
struct Digested {
    declared: DeclaredWrites,
    writes: Arc<Writes>,
}

/// Whether two declarations are the same, telling a clone of the same
/// contents apart without reading them.
fn same_declared(a: &DeclaredWrites, b: &DeclaredWrites) -> bool {
    a.owner == b.owner
        && a.files.len() == b.files.len()
        && a.files.iter().zip(&b.files).all(|((ap, ac), (bp, bc))| {
            ap == bp && ((ac.as_ptr() == bc.as_ptr() && ac.len() == bc.len()) || ac == bc)
        })
}

impl TmpfsVolumes {
    /// The tmpfs volumes kept in directories in `root`, with their records
    /// in the records root beside it.
    pub fn new(cipher: Arc<Cipher>, root: PathBuf) -> Self {
        Self {
            cipher,
            root,
            targets: Mutex::default(),
            backoff: Mutex::default(),
            digested: Mutex::default(),
        }
    }

    pub fn cipher(&self) -> &Cipher {
        &self.cipher
    }

    /// The directory each tmpfs volume's directory is kept in.
    // spec: ACTU#volume-storage
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory backing one tmpfs volume, named or anonymous.
    ///
    /// Every part of the runtime that touches a tmpfs volume (the actuator
    /// that creates and removes it, the observer that reports whether it is
    /// there, the translator that builds the container's bind mount, and the
    /// `rt.write` path) addresses the same directory, so the join lives here.
    // spec: ACTU#volume-storage
    pub fn volume_path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The volume `name`'s `declared` writes, digested once for as long as
    /// they stay the same.
    pub fn writes(
        &self,
        name: &str,
        declared: &DeclaredWrites,
    ) -> Result<Arc<Writes>, TmpfsWriteError> {
        if let Some(digested) = self.digested.lock().get(name)
            && same_declared(&digested.declared, declared)
        {
            return Ok(Arc::clone(&digested.writes));
        }
        let writes = Arc::new(Writes::new(&self.cipher, declared)?);
        self.digested.lock().insert(
            name.to_owned(),
            Digested {
                declared: declared.clone(),
                writes: Arc::clone(&writes),
            },
        );
        Ok(writes)
    }

    /// Replace the current writes of every named tmpfs volume. A volume
    /// absent from `targets` has no known current writes until it is back,
    /// and keeps its back-off, since its absence says nothing of whether it
    /// is in line.
    pub fn set_targets(&self, targets: HashMap<String, Target>) {
        self.digested
            .lock()
            .retain(|name, _| targets.contains_key(name));
        *self.targets.lock() = targets;
    }

    pub fn target(&self, name: &str) -> Option<Target> {
        self.targets.lock().get(name).cloned()
    }

    /// Whether a pass over `name` towards `set` is due at `now`.
    // spec: ACTU#failed-passes
    pub fn due(&self, name: &str, set: &str, now: Instant) -> bool {
        self.backoff
            .lock()
            .get(name)
            .is_none_or(|b| b.set != set || now >= b.next)
    }

    /// Note a failed pass over `name` towards `set`, and return the delay
    /// before the next.
    // spec: ACTU#failed-passes
    pub fn failed(&self, name: &str, set: &str, now: Instant) -> Duration {
        let mut backoff = self.backoff.lock();
        let entry = backoff.entry(name.to_owned()).or_insert(Backoff {
            failures: 0,
            next: now,
            set: set.to_owned(),
        });
        // Failures stay consecutive across a change of writes: only a pass
        // that completes ends them.
        set.clone_into(&mut entry.set);
        let delay = FIRST_RETRY
            .saturating_mul(2u32.saturating_pow(entry.failures))
            .min(MAX_RETRY);
        entry.failures = entry.failures.saturating_add(1);
        entry.next = now + delay;
        delay
    }

    /// Note a completed pass over `name`, or the removal of its directory.
    // spec: ACTU#failed-passes
    pub fn completed(&self, name: &str) {
        self.backoff.lock().remove(name);
    }
}

#[cfg(test)]
mod tests;
