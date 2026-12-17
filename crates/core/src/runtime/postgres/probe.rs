//! Connecting to a cluster as its superuser, over its Unix socket.

use std::{path::Path, time::Duration};

#[cfg(unix)]
use tokio_postgres::NoTls;
use tokio_postgres::{Client, error::SqlState};

#[cfg(unix)]
use super::paths::PORT;

/// How long a connection attempt may take before it counts as failed.
#[cfg(unix)]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the whole exchange may take before it counts as failed. A server
/// that accepts the connection and then never answers is a failure to observe,
/// not an answer.
const REACH_TIMEOUT: Duration = Duration::from_secs(10);

/// What a connection attempt to a cluster found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// The cluster accepted the connection and answered, running `version`
    /// of PostgreSQL.
    Accepting { version: String },
    /// The cluster is not accepting connections: it is not listening yet, or
    /// is starting up or shutting down.
    NotAccepting,
    /// Whether the cluster accepts connections could not be established.
    Failed(String),
}

/// Connect to the cluster whose socket is in `socket_dir` as its superuser.
// spec: PGCL#reaching-a-cluster
async fn connect(socket_dir: &Path) -> Result<Client, tokio_postgres::Error> {
    connect_to(socket_dir, "postgres").await
}

/// Connect to the database `dbname` of the cluster whose socket is in
/// `socket_dir` as its superuser.
// spec: PGCL#reaching-a-cluster
#[cfg(unix)]
pub(crate) async fn connect_to(
    socket_dir: &Path,
    dbname: &str,
) -> Result<Client, tokio_postgres::Error> {
    let mut config = tokio_postgres::Config::new();
    config
        .host_path(socket_dir)
        .port(PORT)
        .user("postgres")
        .dbname(dbname)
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

#[cfg(not(unix))]
pub(crate) async fn connect_to(
    _socket_dir: &Path,
    _dbname: &str,
) -> Result<Client, tokio_postgres::Error> {
    todo!("a cluster is reached over its Unix socket, which this platform has none of")
}

/// Whether the cluster whose socket is in `socket_dir` accepts connections,
/// and the version it runs.
// spec: PGCL#cluster-states
pub async fn reach(socket_dir: &Path) -> Reach {
    match tokio::time::timeout(REACH_TIMEOUT, ask(socket_dir)).await {
        Ok(reach) => reach,
        Err(_) => Reach::Failed(format!(
            "the cluster did not answer within {} seconds",
            REACH_TIMEOUT.as_secs()
        )),
    }
}

/// One exchange with the cluster: connect, then ask for its version and start
/// time.
async fn ask(socket_dir: &Path) -> Reach {
    let client = match connect(socket_dir).await {
        Ok(client) => client,
        Err(e) => return classify(&e),
    };
    match client
        .query_one("SELECT current_setting('server_version')", &[])
        .await
    {
        Ok(row) => match row.try_get::<_, String>(0) {
            Ok(version) => Reach::Accepting { version },
            Err(e) => Reach::Failed(format!("reading the server's version: {e}")),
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

/// Run `query` against the cluster whose socket is in `socket_dir`, giving up
/// after the same time a reach does.
async fn query(socket_dir: &Path, sql: &str) -> Result<Vec<tokio_postgres::Row>, String> {
    let exchange = async {
        let client = connect(socket_dir).await.map_err(|e| e.to_string())?;
        client.query(sql, &[]).await.map_err(|e| e.to_string())
    };
    match tokio::time::timeout(REACH_TIMEOUT, exchange).await {
        Ok(rows) => rows,
        Err(_) => Err(format!(
            "the cluster did not answer within {} seconds",
            REACH_TIMEOUT.as_secs()
        )),
    }
}

/// Have the cluster read its configuration file again.
// spec: PGCL#applying-settings
pub async fn reload(socket_dir: &Path) -> Result<(), String> {
    query(socket_dir, "SELECT pg_reload_conf()").await.map(drop)
}

/// The settings in the cluster's configuration file that take effect only
/// when it restarts, by name.
///
/// Read from the file as it stands rather than from the server's settings, so
/// the answer does not depend on whether the server has finished a reload.
// spec: PGCL#applying-settings
pub async fn pending_restart(socket_dir: &Path) -> Result<Vec<String>, String> {
    let rows = query(
        socket_dir,
        "SELECT DISTINCT name FROM pg_file_settings \
         WHERE NOT applied AND error = 'setting could not be applied' ORDER BY name",
    )
    .await?;
    rows.iter()
        .map(|row| row.try_get::<_, String>(0).map_err(|e| e.to_string()))
        .collect()
}

/// The memory, in bytes, the cluster's running shared buffers hold.
// spec: PGCL#resource-parts
pub async fn shared_buffers(socket_dir: &Path) -> Result<u64, String> {
    let rows = query(
        socket_dir,
        "SELECT pg_size_bytes(current_setting('shared_buffers'))",
    )
    .await?;
    let row = rows.first().ok_or("the cluster gave no answer")?;
    let bytes: i64 = row.try_get(0).map_err(|e| e.to_string())?;
    u64::try_from(bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGCL#cluster-states
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_server_that_accepts_and_never_answers_is_a_failure_to_observe() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::UnixListener::bind(dir.path().join(".s.PGSQL.5432")).unwrap();
        // Accept and hold the connection open, saying nothing.
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        assert!(matches!(reach(dir.path()).await, Reach::Failed(_)));
    }

    // spec: PGCL#cluster-states
    #[cfg(unix)]
    #[tokio::test]
    async fn no_socket_is_not_accepting() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(reach(dir.path()).await, Reach::NotAccepting);
    }
}
