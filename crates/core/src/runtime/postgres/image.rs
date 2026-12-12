//! What a base image is: the PostgreSQL major version it runs, and the user it
//! runs it as.

use std::collections::BTreeMap;

use crate::system::types::{ContainerSpec, ExecOutput};

/// What the runtime learnt of a base image by running it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFacts {
    pub major: u32,
    /// The full PostgreSQL version, such as `18.1`.
    pub version: String,
    pub uid: u32,
    pub gid: u32,
}

/// Prints the image's PostgreSQL version, then the uid and gid of its
/// `postgres` user, one to a line.
const PROBE: &str = r#"for d in /usr/lib/postgresql/*/bin; do
  if [ -x "$d/postgres" ]; then PATH="$d:$PATH"; fi
done
postgres --version
id -u postgres
id -g postgres
"#;

/// The container that probes `image`, hardened as every workload container is
/// and on no network.
pub fn probe_spec(image: &str) -> ContainerSpec {
    ContainerSpec {
        name: format!("seedling-postgres-probe-{}", uuid::Uuid::new_v4().simple()),
        image: image.to_owned(),
        command: Vec::new(),
        entrypoint: vec!["/bin/sh".to_owned(), "-c".to_owned(), PROBE.to_owned()],
        env: Vec::new(),
        mounts: Vec::new(),
        network: "none".to_owned(),
        labels: BTreeMap::new(),
        health: None,
        hosts: Vec::new(),
        dns_servers: Vec::new(),
        memory: None,
        cpus: None,
        extra_caps: Vec::new(),
        writable_rootfs: false,
        pids_limit: 64,
        workdir: None,
        user: None,
        stop_signal: None,
        stop_timeout_secs: None,
    }
}

/// Why a base image's facts could not be determined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undetermined(pub String);

impl std::fmt::Display for Undetermined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Read a probe's output.
// spec: PGCL#images
pub fn parse_probe(output: &ExecOutput) -> Result<ImageFacts, Undetermined> {
    if output.exit_code != 0 {
        return Err(Undetermined(format!(
            "the image's PostgreSQL could not be run (exit {}): {}",
            output.exit_code,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let version_line = lines.next().unwrap_or_default();
    let version = parse_version_line(version_line).ok_or_else(|| {
        Undetermined(format!(
            "the image's PostgreSQL version could not be read from {version_line:?}"
        ))
    })?;
    let major = major_of(&version).ok_or_else(|| {
        Undetermined(format!(
            "the major version of PostgreSQL {version} could not be read"
        ))
    })?;
    let id = |what: &str, line: Option<&str>| {
        line.and_then(|l| l.trim().parse::<u32>().ok())
            .ok_or_else(|| Undetermined(format!("the image's postgres {what} could not be read")))
    };
    let uid = id("user", lines.next())?;
    let gid = id("group", lines.next())?;
    Ok(ImageFacts {
        major,
        version,
        uid,
        gid,
    })
}

/// The version in `postgres --version`'s line, `postgres (PostgreSQL) 18.1`
/// optionally followed by a distribution's suffix.
fn parse_version_line(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("postgres (PostgreSQL) ")?;
    let version = rest.split_whitespace().next()?;
    Some(version.to_owned())
}

/// The major version of a PostgreSQL version: its leading number, as in `18`
/// of `18.1` or `19` of `19beta1`.
pub fn major_of(version: &str) -> Option<u32> {
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|&m| m > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str) -> ExecOutput {
        ExecOutput {
            exit_code: 0,
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    // spec: PGCL#images
    #[test]
    fn a_debian_build_is_read() {
        let facts = parse_probe(&output(
            "postgres (PostgreSQL) 18.1 (Debian 18.1-1.pgdg13+2)\n26\n26\n",
        ))
        .unwrap();
        assert_eq!(
            facts,
            ImageFacts {
                major: 18,
                version: "18.1".to_owned(),
                uid: 26,
                gid: 26
            }
        );
    }

    #[test]
    fn a_prerelease_has_its_major() {
        assert_eq!(major_of("19beta1"), Some(19));
        assert_eq!(major_of("beta"), None);
    }

    // spec: PGCL#images
    #[test]
    fn an_image_without_postgres_is_undetermined() {
        let failed = ExecOutput {
            exit_code: 127,
            stdout: Vec::new(),
            stderr: b"postgres: not found".to_vec(),
        };
        assert!(parse_probe(&failed).is_err());
        assert!(parse_probe(&output("nginx version: 1.27\n0\n0\n")).is_err());
        assert!(parse_probe(&output("postgres (PostgreSQL) 18.1\n")).is_err());
    }
}
