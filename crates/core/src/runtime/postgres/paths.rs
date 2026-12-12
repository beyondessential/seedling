use std::path::PathBuf;

use seedling_protocol::names::PostgresClusterName;

use crate::runtime::identity::VolumeName;

/// Where the runtime keeps each cluster's socket directory on the host.
///
/// Under `/run` so a socket path fits the platform's limit whatever the data
/// directory is, and so the directory does not outlive a reboot.
pub const SOCKET_ROOT: &str = "/run/seedling/postgres";

/// The name of the external volume through which the built-in definition
/// mounts a cluster's data.
pub const DATA_VOLUME: &str = "data";

/// The name of the external volume through which the built-in definition
/// mounts a cluster's socket directory.
pub const SOCKET_VOLUME: &str = "run";

/// The cluster's data volume, in the volume store.
// spec: PGCL#clusters
pub fn data_volume(name: &PostgresClusterName) -> VolumeName {
    VolumeName::for_app(name.key().as_str(), DATA_VOLUME)
}

/// The host directory holding the cluster's Unix socket.
// spec: PGCL#reaching-a-cluster
pub fn socket_dir(name: &PostgresClusterName) -> PathBuf {
    PathBuf::from(SOCKET_ROOT).join(name.as_str())
}

/// The port the cluster listens on, on its socket and its pod network.
pub const PORT: u16 = 5432;
