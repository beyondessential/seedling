//! The mesh directory: what is in it, and what to make of it on starting.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use grove::{
    id::NodeId,
    key::IdentityKey,
    node::{begin, begin_again},
    state::{Asker, Change, State, StateError},
};
use seedling_core::runtime::{
    db::migrate::{MigrateError, RUNNING},
    mesh::control::{CONNECTIONS, SOCKET, STATE},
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
const STATE_KEY: &str = "mesh.db.key";

/// What SQLite puts beside a database.
const BESIDE_STATE: [&str; 3] = ["-journal", "-wal", "-shm"];

pub struct Directory {
    path: PathBuf,
    provider: Box<dyn KeyStoreProvider + Send + Sync>,
}

/// A node's keys and state.
pub struct Kept {
    pub store: Unlocked,
    pub keys: Vec<IdentityKey>,
}

/// Why a node can't be taken up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A file is missing or can't be read.
    // spec: MPRC#unreadable-state
    Unreadable { file: String, problem: String },
    /// The state is undamaged, and this version can't use it.
    // spec: MPRC#mesh-state-migrations
    Unusable { problem: String },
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
        if let Some(mode) = private_files::exposed_mode(&path)? {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o700))?;
        }
        Ok(Self { path, provider })
    }

    pub fn socket(&self) -> PathBuf {
        self.path.join(SOCKET)
    }

    // spec: MPRC#mesh-directory-contents
    pub fn connection_log(&self) -> PathBuf {
        self.path.join(CONNECTIONS)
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

    /// See what is here, keeping keys sealed or not as `sealed` has it, or as
    /// the runtime last said where that is nothing. Gives nothing where no node
    /// has begun here.
    // spec: MPRC#unreadable-state
    pub fn open(&self, sealed: Option<bool>) -> Result<Option<Kept>, Fault> {
        let identities = self.identities().map_err(|error| {
            Fault::of_state(format!("the mesh directory cannot be read: {error}"))
        })?;
        // There may be state without its being possible to tell what's in it.
        if !private_files::exists(&self.state()).map_err(Fault::of_state)? {
            return match identities.is_empty() {
                true => Ok(None),
                false => Err(Fault::missing_state()),
            };
        }

        let store = Store::open(&self.state()).map_err(Fault::of_opening)?;
        self.sweep(&store);
        if !store.has_identity().map_err(Fault::of_state)? {
            // The process stopped as it was beginning, before anything was
            // known of the mesh that it had in mind.
            let left = self.identities().map_err(Fault::of_state)?;
            return match left.is_empty() {
                true => Ok(None),
                false => Err(Fault::of_state("it holds no identity")),
            };
        }

        let sealed = match sealed {
            Some(sealed) => sealed,
            None => store
                .told()
                .map_err(Fault::of_state)?
                .is_none_or(|told| told.sealed),
        };
        let key = self.load(&self.state_key(), sealed)?;
        let store = Unlocked::new(store, &key).map_err(Fault::of_state)?;
        let keys = self.keys(&store, sealed)?;
        Ok(Some(Kept { store, keys }))
    }

    /// The key of every identity in use.
    pub fn keys(&self, store: &Unlocked, sealed: bool) -> Result<Vec<IdentityKey>, Fault> {
        let mut identities = Vec::new();
        let mut take = |change| {
            if let Change::Identities(nodes) = change {
                identities = nodes;
            }
        };
        store.load(&mut take).map_err(Fault::of_state)?;
        let keys = identities.iter().map(|node| {
            let files = self.identity_key(*node);
            let key = identity(&self.load(&files, sealed)?);
            match key.node_id() == *node {
                true => Ok(key),
                false => Err(Fault::Unreadable {
                    file: name_of(files.at_fault()),
                    problem: "it holds the key of another node".into(),
                }),
            }
        });
        keys.collect()
    }

    fn load(&self, files: &KeyFiles, sealed: bool) -> Result<Key, Fault> {
        let fault = |problem: String| Fault::Unreadable {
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
        self.make(sealed, |store, node| begin(store, node))
    }

    /// Discard everything here, whatever state it's in, and begin a mesh of
    /// one.
    // spec: MPRC#unreadable-state
    pub fn begin_again(&self, sealed: bool, asked_by: &Asker) -> Result<Kept, FilesError> {
        for node in self.identities()? {
            self.identity_key(node).remove()?;
        }
        for beside in BESIDE_STATE {
            private_files::remove_if_present(&self.path.join(format!("{STATE}{beside}")))?;
        }
        private_files::remove_if_present(&self.state())?;
        self.state_key().remove()?;
        warn!("discarded the keys and state of a node that could not be read");
        self.make(sealed, |store, node| begin_again(store, node, asked_by))
    }

    fn make(
        &self,
        sealed: bool,
        begin: impl FnOnce(&Unlocked, NodeId) -> Result<(), StateError>,
    ) -> Result<Kept, FilesError> {
        // One left by an attempt that got no further has protected nothing yet.
        let (key, _) = self
            .state_key()
            .load_or_else(&*self.provider, !sealed, generate)?;
        let store = Unlocked::new(Store::open(&self.state())?, &key)?;
        let identity = self.new_identity(&store.store, sealed)?;
        begin(&store, identity.node_id())?;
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
    pub fn sweep(&self, store: &Store) {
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

/// Whether an error says that the database itself is damaged.
fn is_damage(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(
        error.sqlite_error_code(),
        Some(DatabaseCorrupt | NotADatabase)
    )
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (file, problem) = match self {
            Self::Unreadable { file, problem } => (file.as_str(), problem),
            Self::Unusable { problem } => (STATE, problem),
        };
        write!(f, "{file}: {problem}")
    }
}

impl Fault {
    pub fn of_state(problem: impl fmt::Display) -> Self {
        Self::Unreadable {
            file: STATE.into(),
            problem: problem.to_string(),
        }
    }

    /// Tell a state that this version cannot use, and another can, from one
    /// that is damaged.
    // spec: MPRC#mesh-state-migrations
    // spec: FLT#mesh-faults
    fn of_opening(error: StoreError) -> Self {
        let StoreError::Migrate { source } = &error else {
            return Self::of_state(error);
        };
        let problem = match source {
            MigrateError::Unknown { .. } => {
                format!("{source}; install the version that applied them, or a later one")
            }
            MigrateError::Failed { source: cause, .. } if !is_damage(cause) => format!(
                "{source}; this is Seedling {RUNNING}, and the version that ran before it can \
                 still use the database"
            ),
            _ => return Self::of_state(error),
        };
        Self::Unusable { problem }
    }

    /// Why a node could not be begun.
    pub fn of_beginning(error: FilesError) -> Self {
        match error {
            FilesError::Store { source } => Self::of_opening(source),
            other => Self::of_state(other),
        }
    }

    /// What is said of the state where the runtime knows that there was some.
    pub fn missing_state() -> Self {
        Self::of_state("it is missing")
    }
}

#[cfg(test)]
pub(crate) mod tests;
