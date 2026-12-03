//! The metrics store as the rest of the runtime reaches it: opened when first
//! wanted, and again on each later use while it has not opened.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use parking_lot::Mutex;

use super::store::Store;

enum Place {
    File(PathBuf),
    Memory,
}

/// The metrics store, which the runtime keeps running without while it cannot
/// be opened.
// spec: MTR#sampling
pub struct MetricsStore {
    place: Place,
    open: Mutex<Option<Arc<Store>>>,
}

impl MetricsStore {
    /// The store in the file at `path`, created when it is first opened.
    pub fn at(path: &Path) -> Self {
        Self {
            place: Place::File(path.to_owned()),
            open: Mutex::new(None),
        }
    }

    pub fn in_memory() -> Self {
        Self {
            place: Place::Memory,
            open: Mutex::new(None),
        }
    }

    /// The open store, opening it now if it is not. Opening reads the file,
    /// so call from a thread that may block.
    pub fn get(&self) -> Result<Arc<Store>, String> {
        let mut open = self.open.lock();
        if let Some(store) = open.as_ref() {
            return Ok(Arc::clone(store));
        }
        let store = match &self.place {
            Place::File(path) => Store::open(path),
            Place::Memory => Store::open_in_memory().map_err(Into::into),
        }
        .map_err(|e| format!("cannot open the metrics store: {e}"))?;
        let store = Arc::new(store);
        *open = Some(Arc::clone(&store));
        Ok(store)
    }
}
