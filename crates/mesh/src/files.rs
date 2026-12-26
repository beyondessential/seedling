//! The mesh directory: what is in it, and what to make of it on starting.

use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use grove::{
    id::NodeId,
    key::IdentityKey,
    node::{begin, begin_again},
    state::{Asker, Saved, State, StateError},
};
use seedling_core::runtime::{
    private_files,
    secrets::{
        self,
        key_file::{Key, KeyFiles, KeyStoreProvider, generate},
    },
};
use snafu::Snafu;
use tracing::{info, warn};

use crate::store::{Store, StoreError, Unlocked};

// spec: MPRC#mesh-directory-contents
const STATE: &str = "mesh.db";
const STATE_KEY: &str = "mesh.db.key";
const SOCKET: &str = "mesh.sock";

/// What SQLite puts beside a database.
const BESIDE_STATE: [&str; 3] = ["-journal", "-wal", "-shm"];

pub struct Directory {
    path: PathBuf,
    provider: Box<dyn KeyStoreProvider + Send + Sync>,
}

/// What the directory was found to hold.
pub enum Found {
    /// Neither an identity key nor any state.
    Nothing,
    Node(Box<Kept>),
    Unreadable(Fault),
}

/// A node's keys and state.
pub struct Kept {
    pub store: Unlocked,
    pub keys: Vec<IdentityKey>,
}

/// A file that is missing or can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub file: String,
    pub problem: String,
}

#[derive(Debug, Snafu)]
pub enum FilesError {
    #[snafu(
        display("the mesh directory could not be changed: {source}"),
        context(false)
    )]
    Io { source: io::Error },
    #[snafu(display("a key could not be kept: {source}"), context(false))]
    Key { source: secrets::Error },
    #[snafu(
        display("the state of the mesh could not be kept: {source}"),
        context(false)
    )]
    Store { source: StoreError },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
}

impl Directory {
    /// Take a directory, closed to every other user.
    // spec: MPRC#mesh-directory-contents
    pub fn new(
        path: PathBuf,
        provider: Box<dyn KeyStoreProvider + Send + Sync>,
    ) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        private_files::create_private_dir_all(&path)?;
        let mode = fs::metadata(&path)?.permissions().mode();
        if mode & 0o077 != 0 {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o700))?;
        }
        Ok(Self { path, provider })
    }

    pub fn socket(&self) -> PathBuf {
        self.path.join(SOCKET)
    }

    fn state(&self) -> PathBuf {
        self.path.join(STATE)
    }

    fn state_key(&self) -> KeyFiles {
        KeyFiles::new(&self.path, STATE_KEY)
    }

    // spec: MPRC#mesh-directory-contents
    fn identity_key(&self, node: NodeId) -> KeyFiles {
        KeyFiles::new(&self.path, &format!("{node}.key"))
    }

    /// Every node that there's an identity key of, in either form.
    fn identities(&self) -> io::Result<Vec<NodeId>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            let name = name.strip_suffix(".sealed").unwrap_or(name);
            if let Some(Ok(node)) = name.strip_suffix(".key").map(str::parse)
                && !found.contains(&node)
            {
                found.push(node);
            }
        }
        Ok(found)
    }

    /// Whether there is any state at all, which there may be without its being
    /// possible to tell what's in it.
    fn has_state(&self) -> io::Result<bool> {
        match fs::symlink_metadata(self.state()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// See what is here, keeping keys sealed or not as `sealed` has it, or as
    /// the runtime last said where that is nothing.
    // spec: MPRC#unreadable-state
    pub fn open(&self, sealed: Option<bool>) -> Found {
        match self.look(sealed) {
            Ok(found) => found,
            Err(fault) => Found::Unreadable(fault),
        }
    }

    fn look(&self, sealed: Option<bool>) -> Result<Found, Fault> {
        let of_state = |problem: String| Fault::of_state(problem);
        let identities = self
            .identities()
            .map_err(|error| of_state(format!("the mesh directory cannot be read: {error}")))?;
        if !self
            .has_state()
            .map_err(|error| of_state(error.to_string()))?
        {
            return match identities.is_empty() {
                true => Ok(Found::Nothing),
                false => Err(of_state("it is missing".into())),
            };
        }

        let read = |error: StoreError| of_state(error.to_string());
        let store = Store::open(&self.state()).map_err(read)?;
        self.sweep_with(&store);
        if !store.has_mesh().map_err(read)? {
            // The process stopped as it was beginning, before anything was
            // known of the mesh that it had in mind.
            let left = self
                .identities()
                .map_err(|error| of_state(error.to_string()))?;
            return match left.is_empty() {
                true => Ok(Found::Nothing),
                false => Err(of_state("it holds no mesh".into())),
            };
        }

        let sealed = match sealed {
            Some(sealed) => sealed,
            None => store.told().map_err(read)?.is_none_or(|told| told.sealed),
        };
        let key = self.load(&self.state_key(), sealed)?;
        let store = Unlocked::new(store, &key).map_err(read)?;
        let keys = self.keys(&store, sealed)?;
        Ok(Found::Node(Box::new(Kept { store, keys })))
    }

    /// The key of every identity in use.
    pub fn keys(&self, store: &Unlocked, sealed: bool) -> Result<Vec<IdentityKey>, Fault> {
        let saved: Saved = store
            .load()
            .map_err(|error| Fault::of_state(error.to_string()))?;
        let keys = saved.identities.iter().map(|node| {
            let files = self.identity_key(*node);
            let key = identity(&self.load(&files, sealed)?);
            match key.node_id() == *node {
                true => Ok(key),
                false => Err(Fault {
                    file: name_of(files.at_fault()),
                    problem: "it holds the key of another node".into(),
                }),
            }
        });
        keys.collect()
    }

    fn load(&self, files: &KeyFiles, sealed: bool) -> Result<Key, Fault> {
        let fault = |problem: String| Fault {
            file: name_of(files.at_fault()),
            problem,
        };
        match files.exist() {
            Ok(true) => {}
            Ok(false) => return Err(fault("it is missing".into())),
            Err(error) => return Err(fault(error.to_string())),
        }
        files
            .load(&*self.provider, !sealed)
            .map(|(key, _)| key)
            .map_err(|error| fault(error.to_string()))
    }

    /// Begin a mesh of one where there is nothing.
    // spec: MJN#meshes-of-one
    pub fn begin(&self, sealed: bool) -> Result<Kept, FilesError> {
        self.make(sealed, |store, identity| begin(store, identity).map(drop))
    }

    /// Discard everything here, whatever state it's in, and begin a mesh of
    /// one.
    // spec: MPRC#unreadable-state
    pub fn begin_again(&self, sealed: bool, asked_by: &Asker) -> Result<Kept, FilesError> {
        for node in self.identities()? {
            self.identity_key(node).remove()?;
        }
        for beside in BESIDE_STATE {
            remove(&self.path.join(format!("{STATE}{beside}")))?;
        }
        remove(&self.state())?;
        self.state_key().remove()?;
        warn!("discarded the keys and state of a node that could not be read");
        self.make(sealed, |store, identity| {
            begin_again(store, identity, asked_by).map(drop)
        })
    }

    fn make(
        &self,
        sealed: bool,
        begin: impl FnOnce(&Unlocked, &IdentityKey) -> Result<(), StateError>,
    ) -> Result<Kept, FilesError> {
        // One left by an attempt that got no further has protected nothing yet.
        let (key, _) = self
            .state_key()
            .load_or_else(&*self.provider, !sealed, generate)?;
        let store = Unlocked::new(Store::open(&self.state())?, &key)?;
        let identity = self.new_identity(&store.store, sealed)?;
        begin(&store, &identity)?;
        info!(node = %identity.node_id(), "began a mesh of one");
        Ok(Kept {
            store,
            keys: vec![identity],
        })
    }

    /// Make an identity key and keep it. It goes again when the directory is
    /// next [swept](Self::sweep), unless the identity is in use by then.
    // spec: MIDN#identity-keys
    pub fn new_identity(&self, store: &Store, sealed: bool) -> Result<IdentityKey, FilesError> {
        let seed = generate()?;
        let key = identity(&seed);
        store.expect_key(key.node_id())?;
        self.identity_key(key.node_id())
            .load_or_else(&*self.provider, !sealed, || Ok(seed))?;
        Ok(key)
    }

    /// Discard the keys of identities that the node has given up, or never came
    /// to use.
    // spec: MJN#leaving
    pub fn sweep(&self, store: &Unlocked) {
        self.sweep_with(&store.store);
    }

    fn sweep_with(&self, store: &Store) {
        let swept = store.keys_to_discard().map_err(FilesError::from);
        let swept = swept.and_then(|nodes| {
            nodes.into_iter().try_for_each(|node| {
                self.identity_key(node).remove()?;
                store.key_discarded(node)?;
                info!(%node, "discarded an identity key");
                Ok(())
            })
        });
        if let Err(error) = swept {
            tracing::error!("could not discard an identity key, and will try again: {error}");
        }
    }

    /// Keep every key in the form the host now calls for.
    // spec: MIDN#identity-keys
    pub fn change_form(&self, nodes: &[NodeId], sealed: bool) -> Result<(), Fault> {
        self.load(&self.state_key(), sealed)?;
        for node in nodes {
            self.load(&self.identity_key(*node), sealed)?;
        }
        Ok(())
    }
}

fn identity(seed: &Key) -> IdentityKey {
    use secrecy::ExposeSecret;
    IdentityKey::from_seed(seed.expose_secret())
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Fault {
    pub fn of_state(problem: impl Into<String>) -> Self {
        Self {
            file: STATE.into(),
            problem: problem.into(),
        }
    }

    /// What is said of the state where the runtime knows that there was some.
    pub fn missing_state() -> Self {
        Self::of_state("it is missing")
    }
}

#[cfg(test)]
mod tests;
