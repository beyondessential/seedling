//! The lockfiles a package listing is generated from. Shared with `build.rs`,
//! which tells by them whether a listing is of the dependencies being built.

use std::{fs, io, path::Path};

/// The lockfiles, relative to the repository's root.
pub const PATHS: [&str; 2] = ["Cargo.lock", "crates/web/frontend/package-lock.json"];

/// The lockfiles' contents, with line endings as they are in the repository
/// whatever the checkout made of them.
pub fn read(root: &Path) -> io::Result<String> {
    PATHS
        .iter()
        .map(|path| Ok(fs::read_to_string(root.join(path))?.replace("\r\n", "\n")))
        .collect()
}
