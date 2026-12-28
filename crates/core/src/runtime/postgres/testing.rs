//! A throwaway PostgreSQL server for tests that run statements on a cluster.
//!
//! The server listens only on a Unix socket in a directory of its own, named
//! as a cluster's is, so the runtime's connection code reaches it unchanged.
//! Where no PostgreSQL server is installed, [`Server::start`] answers `None`
//! and a test has nothing to run against.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// A running server, stopped and removed when dropped.
pub struct Server {
    dir: tempfile::TempDir,
    child: Child,
}

fn binary(name: &str) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("/usr/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/lib/postgresql/18/bin"),
        PathBuf::from("/usr/lib/postgresql/17/bin"),
    ];
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(candidates)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

impl Server {
    /// Start a server, or `None` where PostgreSQL is not installed.
    pub fn start() -> Option<Self> {
        let initdb = binary("initdb")?;
        let postgres = binary("postgres")?;
        let dir = tempfile::tempdir().expect("a temporary directory");
        let data = dir.path().join("data");
        let sockets = dir.path().join("sock");
        std::fs::create_dir(&sockets).expect("a socket directory");
        let status = Command::new(initdb)
            .args(["-U", "postgres", "--auth=trust", "-D"])
            .arg(&data)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let child = Command::new(postgres)
            .arg("-D")
            .arg(&data)
            .arg("-k")
            .arg(&sockets)
            .args(["-c", "listen_addresses=", "-c", "port=5432"])
            // A prepared transaction is how a test keeps a database busy.
            .args(["-c", "max_prepared_transactions=2"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let server = Self { dir, child };
        let ready = binary("pg_isready");
        let socket = server.sockets().join(".s.PGSQL.5432");
        let deadline = Instant::now() + Duration::from_secs(30);
        // The socket appears before the server accepts connections, and a
        // loaded machine takes longer over the rest of the start-up than a
        // wait of a fixed length can be set to cover.
        while !(socket.exists() && server.accepts(ready.as_deref())) {
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }

    /// Whether the server answers, rather than refusing while it starts up.
    fn accepts(&self, ready: Option<&Path>) -> bool {
        let Some(ready) = ready else {
            // Without pg_isready, how long the rest of the start-up takes can
            // only be guessed at.
            std::thread::sleep(Duration::from_millis(300));
            return true;
        };
        Command::new(ready)
            .arg("-h")
            .arg(self.sockets())
            .args(["-p", "5432"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// The directory holding the server's socket.
    pub fn sockets(&self) -> PathBuf {
        self.dir.path().join("sock")
    }

    /// The directory the server keeps its data in.
    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
