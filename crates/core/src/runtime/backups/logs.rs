//! What a `seedling-logs` snapshot holds.

use std::{ffi::OsStr, fs::File, io, path::Path};

/// The directory the audit log at `audit_log` is in.
fn directory(audit_log: &Path) -> &Path {
    audit_log
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// spec: BKP#log-contents
/// Whether `name` is the live audit log's, or one a rotation made of it.
fn belongs(live: &OsStr, name: &OsStr) -> bool {
    let (live, name) = (live.as_encoded_bytes(), name.as_encoded_bytes());
    matches!(name.strip_prefix(live), Some([] | [b'.' | b'-', _, ..]))
}

// spec: BKP#log-contents
/// Put the audit log at `audit_log` and the files a rotation made of it into
/// `dest`, which exists and is empty, or say why that cannot be done.
pub fn stage(audit_log: &Path, dest: &Path) -> Result<(), String> {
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
        place(&from, &to)
            .map_err(|e| format!("cannot stage {} for the backup: {e}", from.display()))?;
    }
    Ok(())
}

/// Link `from` to `to`, or copy it where it cannot be linked, as when the two
/// are on different filesystems.
fn place(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    match copy(from, to) {
        // Rotated away between listing and copying: nothing to back up.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Copy `from` to `to`, keeping the original's modification time so that kopia
/// does not read an unchanged file afresh on every run.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let modified = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    File::options().write(true).open(to)?.set_modified(modified)
}

#[cfg(test)]
mod tests;
