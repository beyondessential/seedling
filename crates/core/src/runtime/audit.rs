use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use seedling_protocol::{
    events::{EventReceiver, PublishedEvent},
    names::AppName,
};
use tokio::{sync::broadcast, task::JoinHandle};
use tracing::{error, warn};

use crate::runtime::{
    db::DbHandle,
    private_files::{file_identity, open_private_append, restrict_dir},
};

// spec: AUD#storage
pub struct AuditWriter {
    writer: BufWriter<File>,
    path: PathBuf,
    inode: u64,
}

impl AuditWriter {
    // spec: AUD#storage
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            // Only a directory made here is this log's to give a mode: an
            // existing one, such as `/var/log` itself, belongs to the host and
            // is not reset on every open.
            fs::create_dir_all(parent)?;
            restrict_dir(parent)?;
        }

        let file = open_private_append(path)?;

        let inode = file_identity(&file.metadata()?);

        Ok(Self {
            writer: BufWriter::new(file),
            path: path.to_owned(),
            inode,
        })
    }

    // spec: AUD#rotation
    pub fn reopen_if_rotated(&mut self) -> io::Result<()> {
        let needs_reopen = match fs::metadata(&self.path) {
            Ok(meta) => file_identity(&meta) != self.inode,
            Err(_) => true,
        };

        if needs_reopen {
            let new = Self::open(&self.path)?;
            self.writer = new.writer;
            self.inode = new.inode;
        }

        Ok(())
    }

    // spec: AUD#entries
    pub fn write_event(&mut self, entry: &serde_json::Value) -> io::Result<()> {
        self.reopen_if_rotated()?;
        serde_json::to_writer(&mut self.writer, entry).map_err(io::Error::other)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }
}

/// Where audit entries go, and what the runtime knows of its failing to write
/// them.
///
/// The log is opened again before each entry for as long as it is not open, so
/// a log that cannot be opened at start is written as soon as it can be.
// spec: AUD#write-failures
pub struct AuditSink {
    path: PathBuf,
    writer: Option<AuditWriter>,
    /// Events not written since the log last took one.
    unwritten: u64,
    /// Whether `audit_log_unavailable` may be filed and so may need clearing.
    /// Unknown after a restart, so the first successful write clears it.
    fault_may_be_active: bool,
}

impl AuditSink {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            writer: None,
            unwritten: 0,
            fault_may_be_active: true,
        }
    }

    fn fault_key() -> crate::runtime::faults::FaultKey {
        crate::runtime::faults::FaultKey::app_wide(
            &AppName::new_unchecked("seedling"),
            "audit_log_unavailable",
        )
    }

    // spec: AUD#write-failures
    /// Open the log before any entry arrives, so a log that cannot be opened
    /// holds the fault from the start rather than from the first entry.
    pub fn open(&mut self, db: &DbHandle) {
        match AuditWriter::open(&self.path) {
            Ok(writer) => {
                self.writer = Some(writer);
                self.cleared(db);
            }
            Err(e) => self.failed(&e, db),
        }
    }

    fn cleared(&mut self, db: &DbHandle) {
        self.unwritten = 0;
        if self.fault_may_be_active {
            self.fault_may_be_active = false;
            db.call(|db| {
                let _ = crate::runtime::faults::clear_fault_by_key(db, &Self::fault_key());
            });
        }
    }

    fn failed(&mut self, e: &io::Error, db: &DbHandle) {
        self.fault_may_be_active = true;
        let description = format!(
            "the audit log {} cannot be written: {e}; {} events have gone unwritten while this fault was active",
            self.path.display(),
            self.unwritten
        );
        db.call(move |db| {
            let key = Self::fault_key();
            let filed = crate::runtime::faults::file_once(
                db,
                &key,
                &crate::runtime::faults::FaultMeta::default(),
                &description,
            );
            match filed {
                Ok(false) => {
                    let _ = crate::runtime::faults::update_description(db, &key, &description);
                }
                Ok(true) => {}
                Err(e) => error!("cannot file audit_log_unavailable: {e}"),
            }
        });
    }

    // spec: AUD#entries
    // spec: AUD#write-failures
    /// Write one entry, opening the log first if it is not open, and report the
    /// outcome through the fault. An entry that could not be made is reported
    /// as one that could not be written.
    pub fn record(&mut self, entry: Result<serde_json::Value, String>, db: &DbHandle) {
        match entry
            .map_err(io::Error::other)
            .and_then(|entry| self.write(&entry))
        {
            Ok(()) => self.cleared(db),
            Err(e) => {
                error!(path = %self.path.display(), "failed to write audit event: {e}");
                self.unwritten += 1;
                self.failed(&e, db);
            }
        }
    }

    /// Write `entry`, opening the log first if it is not open. A log that
    /// fails a write is opened afresh for the next.
    fn write(&mut self, entry: &serde_json::Value) -> io::Result<()> {
        let mut writer = match self.writer.take() {
            Some(writer) => writer,
            None => AuditWriter::open(&self.path)?,
        };
        writer.write_event(entry)?;
        self.writer = Some(writer);
        Ok(())
    }
}

// spec: AUD#entries
/// Write each event from `rx` to the audit log as `entry` makes it.
pub fn spawn_audit_task(
    path: PathBuf,
    mut rx: EventReceiver,
    db: DbHandle,
    mut entry: impl FnMut(&PublishedEvent) -> Result<serde_json::Value, String> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut sink = AuditSink::new(path);
        sink.open(&db);
        loop {
            match rx.recv_published().await {
                Ok(event) => sink.record(entry(&event), &db),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    // spec: AUD#write-failures
                    warn!(dropped = n, "audit log receiver lagged, events lost");
                    db.call(move |db| {
                        // spec: FLT#filing-and-clearing — an event fault: it records
                        // that lag happened, and there is no "currently
                        // lagging" set to converge against. Dedup on file, and
                        // the clear path is the operator's: the fault stands
                        // until acknowledged, because nothing else can know
                        // the dropped events have been accounted for. Without
                        // the dedup, a lagging feed filed one fault per lag
                        // event without bound and GC prunes only cleared ones.
                        let seedling_app = AppName::new_unchecked("seedling");
                        let _ = crate::runtime::faults::file_once(
                            db,
                            &crate::runtime::faults::FaultKey::app_wide(&seedling_app, "audit_lag"),
                            &crate::runtime::faults::FaultMeta::default(),
                            &format!("audit log receiver lagged, {n} events dropped"),
                        );
                    });
                }
                Err(broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use seedling_protocol::events::OiEvent;
    use tempfile::TempDir;

    use super::*;

    fn test_event(app: &str) -> serde_json::Value {
        serde_json::to_value(OiEvent::AppRegistered {
            timestamp: jiff::Timestamp::now(),
            app: AppName::new_unchecked(app),
            generation: 1,
            actor: None,
        })
        .unwrap()
    }

    // spec: AUD#write-failures
    #[test]
    fn an_audit_log_that_cannot_be_opened_files_a_fault_counting_events_and_clears_once_it_opens() {
        let dir = TempDir::new().unwrap();
        // A directory where the file belongs, so it cannot be opened for writing.
        let path = dir.path().join("audit.log");
        fs::create_dir(&path).unwrap();
        let db = DbHandle::open_in_memory().unwrap();
        let mut sink = AuditSink::new(path.clone());
        let held = |db: &DbHandle| -> Vec<String> {
            db.call(|db| {
                crate::runtime::faults::list_active_faults(
                    db,
                    Some(&AppName::new_unchecked("seedling")),
                )
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == "audit_log_unavailable")
                .map(|f| f.description)
                .collect()
            })
        };

        sink.open(&db);
        assert_eq!(
            held(&db).len(),
            1,
            "a log that cannot be opened holds the fault before any entry"
        );
        sink.record(Ok(test_event("a")), &db);
        sink.record(Ok(test_event("b")), &db);
        let faults = held(&db);
        assert_eq!(faults.len(), 1, "one fault, whatever the count: {faults:?}");
        assert!(faults[0].contains("2 events"), "{}", faults[0]);

        // The obstruction goes; the next entry opens the log and writes.
        fs::remove_dir(&path).unwrap();
        sink.record(Ok(test_event("c")), &db);
        assert!(
            held(&db).is_empty(),
            "the fault must clear on the next write"
        );
        assert!(fs::read_to_string(&path).unwrap().contains("\"app\":\"c\""));
    }

    // spec: AUD#write-failures
    #[test]
    fn an_entry_that_cannot_be_made_is_reported_as_unwritten() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("audit.log");
        let db = DbHandle::open_in_memory().unwrap();
        let mut sink = AuditSink::new(path.clone());
        let held = |db: &DbHandle| -> Vec<String> {
            db.call(|db| {
                crate::runtime::faults::list_active_faults(
                    db,
                    Some(&AppName::new_unchecked("seedling")),
                )
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == "audit_log_unavailable")
                .map(|f| f.description)
                .collect()
            })
        };

        sink.open(&db);
        sink.record(Err("its app's sensitive values cannot be read".into()), &db);
        let faults = held(&db);
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("cannot be read"), "{}", faults[0]);

        sink.record(Ok(test_event("d")), &db);
        assert!(held(&db).is_empty(), "the next entry written clears it");
        assert!(fs::read_to_string(&path).unwrap().contains("\"app\":\"d\""));
    }

    // spec: AUD#storage
    #[cfg(unix)]
    #[test]
    fn an_existing_parent_directory_keeps_its_mode_and_a_new_one_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let existing = dir.path().join("shared");
        fs::create_dir(&existing).unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o755)).unwrap();

        AuditWriter::open(&existing.join("audit.log")).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&existing), 0o755, "an existing directory was reset");

        let fresh = dir.path().join("made-here");
        AuditWriter::open(&fresh.join("audit.log")).unwrap();
        assert_eq!(mode(&fresh), 0o750);
    }

    #[test]
    // spec: AUD#storage
    fn open_creates_parent_dirs() {
        let tmp = TempDir::new().unwrap();
        let nested = tmp.path().join("a").join("b").join("audit.log");

        let _writer = AuditWriter::open(&nested).unwrap();

        assert!(nested.parent().unwrap().is_dir());
        assert!(nested.exists());
    }

    #[test]
    // spec: AUD#storage
    // spec: AUD#entries
    fn write_event_produces_json_line() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("audit.log");

        let mut writer = AuditWriter::open(&path).unwrap();
        writer.write_event(&test_event("testapp")).unwrap();

        let contents = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 1);

        let val: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(val["type"], "AppRegistered");
        assert_eq!(val["app"], "testapp");
        assert!(val["timestamp"].is_string());
    }

    #[test]
    // spec: AUD#rotation
    // spec: AUD#write-failures
    fn reopen_after_rotation() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("audit.log");
        let rotated = tmp.path().join("audit.log.1");

        let mut writer = AuditWriter::open(&path).unwrap();
        writer.write_event(&test_event("before")).unwrap();

        fs::rename(&path, &rotated).unwrap();

        writer.write_event(&test_event("after")).unwrap();

        assert!(path.exists());
        let contents = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 1);

        let val: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(val["app"], "after");
    }

    #[test]
    fn write_multiple_events() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("audit.log");

        let mut writer = AuditWriter::open(&path).unwrap();
        writer.write_event(&test_event("app1")).unwrap();
        writer.write_event(&test_event("app2")).unwrap();
        writer.write_event(&test_event("app3")).unwrap();

        let contents = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 3);

        for line in &lines {
            let val: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(val["type"], "AppRegistered");
        }
    }
}
