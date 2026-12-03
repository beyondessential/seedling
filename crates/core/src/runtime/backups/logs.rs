//! What a `seedling-logs` snapshot holds.

use std::path::{Path, PathBuf};

// spec: BKP#log-contents
/// The directory a `seedling-logs` snapshot holds: the one the audit log's
/// configured path is in, so that the files an external tool has rotated the
/// log into are in it as well as the live file.
pub fn directory(audit_log: &Path) -> PathBuf {
    let parent = audit_log
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::path::absolute(parent).unwrap_or_else(|_| parent.to_path_buf())
}

// spec: BKP#log-contents
/// That `directory` can be snapshotted, or why it cannot.
pub fn check(directory: &Path) -> Result<(), String> {
    match std::fs::metadata(directory) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "the audit log's directory {} is not a directory",
            directory.display()
        )),
        Err(e) => Err(format!(
            "the audit log's directory {} cannot be read: {e}",
            directory.display()
        )),
    }
}

#[cfg(test)]
mod tests;
