use seedling_protocol::names::PostgresClusterName;

use crate::runtime::identity::VolumeName;

/// Where the runtime keeps each cluster's socket directory on the host, one
/// directory per cluster name.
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

/// Where the runtime keeps each cluster's configuration directory on the
/// host, one directory per cluster name.
pub const CONF_ROOT: &str = "/run/seedling/postgres-conf";

/// The name of the external volume through which the built-in definition
/// mounts a cluster's configuration directory.
pub const CONF_VOLUME: &str = "conf";

/// The configuration file in a cluster's configuration directory.
pub const CONF_FILE: &str = "postgresql.conf";

/// The authentication rules file in a cluster's configuration directory.
pub const HBA_FILE: &str = "pg_hba.conf";

/// The cluster's data volume, in the volume store.
// spec: PGCL#clusters
pub fn data_volume(name: &PostgresClusterName) -> VolumeName {
    VolumeName::for_app(name.key().as_str(), DATA_VOLUME)
}

/// The port the cluster listens on, on its socket and its pod network.
pub const PORT: u16 = 5432;
