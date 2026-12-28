//! The mesh connection log, as a `seedling-logs` snapshot holds it.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs::File,
    io::{self, BufWriter, Write as _},
    path::Path,
};

use seedling_protocol::mesh::services::LoggedConnection;

use super::staging::{Cleanup, off_executor};
use crate::runtime::{
    mesh::{Mesh, store::Held},
    private_files,
};

/// How many entries are read at a time.
const PAGE: usize = 5_000;

/// The entries of the connection log that a snapshot holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Holds {
    /// Which log they are of.
    pub series: u64,
    pub held: Held,
}

// spec: BKP#connection-log-files
/// Put the entries of the connection log that no backup is known to hold under
/// `connections/` in the staged folder, and say which those are. A log that
/// can't be read in whole is left out.
pub(super) async fn stage(
    mesh: &Mesh,
    mut guard: Cleanup,
) -> Result<(Cleanup, Option<Holds>), String> {
    (guard, ()) = off_executor(guard, |dir| {
        let dir = dir.join("connections");
        private_files::create_private_dir_all(&dir)
            .map_err(|e| format!("cannot make {}: {e}", dir.display()))
    })
    .await?;
    let mut holds: Option<Holds> = None;
    let read = loop {
        let after = holds.as_ref().and_then(|holds| holds.held.last());
        let after = after.map_or(0, |(_, last)| *last);
        let page = match mesh.unmarked(after, PAGE).await {
            Ok(page) => page,
            Err(e) => break Err(e.message),
        };
        let so_far = holds.get_or_insert_with(|| Holds {
            series: page.series,
            held: Held::new(),
        });
        if so_far.series != page.series {
            break Err("it was replaced while it was read".into());
        }
        for entry in &page.connections {
            hold(&mut so_far.held, entry.connection_id);
        }
        // An empty page has nothing after it, whatever it says.
        let more = page.more && !page.connections.is_empty();
        (guard, ()) = off_executor(guard, move |dir| {
            write(&dir.join("connections"), &page.connections)
                .map_err(|e| format!("cannot stage the mesh connection log for the backup: {e}"))
        })
        .await?;
        if !more {
            break Ok(());
        }
    };
    let Err(why) = read else {
        return Ok((guard, holds));
    };
    tracing::error!(
        "the mesh connection log is left out of this backup, as it cannot be read: {why}"
    );
    (guard, ()) = off_executor(guard, |dir| {
        let dir = dir.join("connections");
        std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot remove {}: {e}", dir.display()))
    })
    .await?;
    Ok((guard, None))
}

/// Add the entry numbered `id`, which is above every one before it.
fn hold(held: &mut Held, id: i64) {
    match held.last_mut() {
        Some((_, last)) if id.checked_sub(1) == Some(*last) => *last = id,
        _ => held.push((id, id)),
    }
}

/// Add entries to the files of the days on which they opened.
fn write(dir: &Path, connections: &[LoggedConnection]) -> io::Result<()> {
    let mut files: BTreeMap<String, BufWriter<File>> = BTreeMap::new();
    for entry in connections {
        let day = entry.opened_at.strftime("%Y-%m-%d").to_string();
        let file = match files.entry(day) {
            Entry::Occupied(had) => had.into_mut(),
            Entry::Vacant(new) => {
                let path = dir.join(format!("{}.jsonl", new.key()));
                new.insert(BufWriter::new(private_files::open_private_append(&path)?))
            }
        };
        serde_json::to_writer(&mut *file, entry)?;
        file.write_all(b"\n")?;
    }
    for file in files.into_values() {
        file.into_inner()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
