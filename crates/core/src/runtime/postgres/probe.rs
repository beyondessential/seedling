//! Connecting to a cluster as its superuser, over its Unix socket.

use std::{path::Path, time::Duration};

use tokio_postgres::{Client, NoTls, error::SqlState};

use super::paths::PORT;

/// How long a connection attempt may take before it counts as failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What a connection attempt to a cluster found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// The cluster accepted the connection and answered, running `version`
    /// of PostgreSQL since `started_at`, as the server gives its start time.
    Accepting { version: String, started_at: String },
    /// The cluster is not accepting connections: it is not listening yet, or
    /// is starting up or shutting down.
    NotAccepting,
    /// Whether the cluster accepts connections could not be established.
    Failed(String),
}

/// Connect to the cluster whose socket is in `socket_dir` as its superuser.
// spec: PGCL#reaching-a-cluster
pub async fn connect(socket_dir: &Path) -> Result<Client, tokio_postgres::Error> {
    let mut config = tokio_postgres::Config::new();
    config
        .host_path(socket_dir)
        .port(PORT)
        .user("postgres")
        .dbname("postgres")
        .application_name("seedling")
        .connect_timeout(CONNECT_TIMEOUT);
    let (client, connection) = config.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::debug!("cluster connection ended: {e}");
        }
    });
    Ok(client)
}

/// Whether the cluster whose socket is in `socket_dir` accepts connections,
/// and the version it runs.
// spec: PGCL#cluster-states
pub async fn reach(socket_dir: &Path) -> Reach {
    let client = match connect(socket_dir).await {
        Ok(client) => client,
        Err(e) => return classify(&e),
    };
    match client
        .query_one(
            "SELECT current_setting('server_version'), pg_postmaster_start_time()::text",
            &[],
        )
        .await
    {
        Ok(row) => match (row.try_get::<_, String>(0), row.try_get::<_, String>(1)) {
            (Ok(version), Ok(started_at)) => Reach::Accepting {
                version,
                started_at,
            },
            (Err(e), _) | (_, Err(e)) => {
                Reach::Failed(format!("reading the server's version: {e}"))
            }
        },
        Err(e) => classify(&e),
    }
}

/// Only the errors that mean "not accepting connections" say so; every other
/// failure is a failure to observe, never a definite answer.
fn classify(e: &tokio_postgres::Error) -> Reach {
    if let Some(db) = e.as_db_error()
        && (*db.code() == SqlState::CANNOT_CONNECT_NOW || *db.code() == SqlState::ADMIN_SHUTDOWN)
    {
        return Reach::NotAccepting;
    }
    let io = std::error::Error::source(e).and_then(|s| s.downcast_ref::<std::io::Error>());
    if let Some(io) = io
        && matches!(
            io.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        )
    {
        return Reach::NotAccepting;
    }
    Reach::Failed(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGCL#cluster-states
    #[tokio::test]
    async fn no_socket_is_not_accepting() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(reach(dir.path()).await, Reach::NotAccepting);
    }
}
