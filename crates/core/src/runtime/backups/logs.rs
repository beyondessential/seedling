//! What a `seedling-logs` snapshot holds.

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use super::journal::{JournalStaging, Seal};
use crate::runtime::private_files;

// spec: BKP#log-contents
/// The layout's version, as a snapshot's `FORMAT` file holds it.
pub const FORMAT: &str = "seedling-logs 1";

// spec: BKP#log-contents
/// Put the `FORMAT` file, the audit log's files under `audit/` and the staged
/// journal logs under `journal/` into `dest`, which exists and is empty, and
/// say which journal log segments it holds, or say why that cannot be done.
pub fn stage(audit_log: &Path, journal: &JournalStaging, dest: &Path) -> Result<Seal, String> {
    let format = dest.join("FORMAT");
    private_files::write_private_file(&format, FORMAT.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", format.display()))?;
    let audit = dest.join("audit");
    private_files::create_private_dir_all(&audit)
        .map_err(|e| format!("cannot make {}: {e}", audit.display()))?;
    stage_audit(audit_log, &audit)?;
    let journal_dir = dest.join("journal");
    private_files::create_private_dir_all(&journal_dir)
        .map_err(|e| format!("cannot make {}: {e}", journal_dir.display()))?;
    journal.seal(&journal_dir)
}

/// The directory the audit log at `audit_log` is in.
fn directory(audit_log: &Path) -> &Path {
    audit_log
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// spec: BKP#audit-log-files
/// Whether `name` is the live audit log's, or one a rotation made of it.
fn belongs(live: &OsStr, name: &OsStr) -> bool {
    let (live, name) = (live.as_encoded_bytes(), name.as_encoded_bytes());
    matches!(name.strip_prefix(live), Some([] | [b'.' | b'-', _, ..]))
}

// spec: BKP#audit-log-files
/// Put the audit log at `audit_log` and the files a rotation made of it into
/// `dest`, which exists and is empty, or say why that cannot be done.
fn stage_audit(audit_log: &Path, dest: &Path) -> Result<(), String> {
    let dir = directory(audit_log);
    let live = audit_log
        .file_name()
        .ok_or_else(|| format!("the audit log's path {} names no file", audit_log.display()))?;
    let entries = std::fs::read_dir(dir).map_err(|e| {
        format!(
            "the audit log's directory {} cannot be read: {e}",
            dir.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            format!(
                "the audit log's directory {} cannot be read: {e}",
                dir.display()
            )
        })?;
        let name = entry.file_name();
        if !belongs(live, &name) {
            continue;
        }
        // A symbolic link or a directory named like a rotated file is not one.
        match entry.file_type() {
            Ok(t) if t.is_file() => {}
            Ok(_) => continue,
            Err(e) => return Err(format!("cannot read {}: {e}", entry.path().display())),
        }
        let from = entry.path();
        let to = dest.join(&name);
        let placed = if name == live {
            freeze(&from, &to)
        } else {
            place(&from, &to)
        };
        placed.map_err(|e| format!("cannot stage {} for the backup: {e}", from.display()))?;
    }
    Ok(())
}

/// Link the rotated file `from` to `to`, or copy it where it cannot be linked,
/// as when the two are on different filesystems. A rotated file is no longer
/// written to, so a link to it is as fixed as a copy.
fn place(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    vanished_is_nothing(copy(from, to, false))
}

// spec: BKP#audit-log-files
/// Copy the live audit log `from` to `to` up to its last complete entry. It is
/// copied rather than linked, since entries keep being appended to it while
/// the snapshot is uploaded.
fn freeze(from: &Path, to: &Path) -> io::Result<()> {
    vanished_is_nothing(copy(from, to, true))
}

/// A file rotated away between listing and copying has nothing to back up.
fn vanished_is_nothing(copied: io::Result<()>) -> io::Result<()> {
    match copied {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Copy `from` to `to`, cut after its last complete entry when
/// `whole_entries`, keeping the original's modification time so that kopia
/// does not read an unchanged file afresh on every run.
fn copy(from: &Path, to: &Path, whole_entries: bool) -> io::Result<()> {
    let modified = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    let file = File::options().read(true).write(true).open(to)?;
    if whole_entries {
        file.set_len(complete_len(&file)?)?;
    }
    file.set_modified(modified)
}

/// The length of `file` up to and including its last line ending.
fn complete_len(mut file: &File) -> io::Result<u64> {
    let mut chunk = [0u8; 8192];
    let mut end = file.metadata()?.len();
    while end > 0 {
        let start = end.saturating_sub(chunk.len() as u64);
        let buf = &mut chunk[..(end - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(buf)?;
        if let Some(i) = buf.iter().rposition(|&b| b == b'\n') {
            return Ok(start + i as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
