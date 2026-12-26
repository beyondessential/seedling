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

/// The user and group the probe runs as: the conventional unprivileged one.
const PROBE_USER: &str = "65534:65534";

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
        shm_size: None,
        cpus: None,
        extra_caps: Vec::new(),
        writable_rootfs: false,
        pids_limit: 64,
        workdir: None,
        // The image's own default user is root for the common PostgreSQL
        // images, and printing a version and reading two ids from the
        // password file needs nothing of it.
        user: Some(PROBE_USER.to_owned()),
        stop_signal: None,
        stop_timeout_secs: None,
        id_range: None,
    }
}

/// Runs the image's PostgreSQL on the arguments given, finding it as the
/// probe does.
const CHECK: &str = r#"for d in /usr/lib/postgresql/*/bin; do
  if [ -x "$d/postgres" ]; then PATH="$d:$PATH"; fi
done
exec postgres "$@"
"#;

/// The container that has `image`'s PostgreSQL check `settings`, as the user
/// `user` the cluster runs it as: PostgreSQL reads each one as it would from
/// its command line, refusing a name it does not know or a value it does not
/// accept, and starts no server.
// spec: PGCL#overrides
pub fn check_spec(image: &str, user: &str, settings: &BTreeMap<String, String>) -> ContainerSpec {
    let mut command = vec![
        "postgres".to_owned(),
        "-c".to_owned(),
        "config_file=/dev/null".to_owned(),
        "-D".to_owned(),
        "/tmp".to_owned(),
        "-C".to_owned(),
        settings
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "server_version".to_owned()),
    ];
    for (name, value) in settings {
        command.push("-c".to_owned());
        command.push(format!("{name}={value}"));
    }
    ContainerSpec {
        name: format!("seedling-postgres-check-{}", uuid::Uuid::new_v4().simple()),
        entrypoint: vec!["/bin/sh".to_owned(), "-c".to_owned(), CHECK.to_owned()],
        command,
        user: Some(user.to_owned()),
        ..probe_spec(image)
    }
}

/// Read a check's output, or say what PostgreSQL refused.
// spec: PGCL#overrides
pub fn parse_check(output: &ExecOutput) -> Result<(), String> {
    if output.exit_code == 0 {
        Ok(())
    } else {
        Err(readable(&output.stderr))
    }
}

/// Longest version an image may report; PostgreSQL's own run to a dozen or
/// so characters, a distribution's suffix aside.
const MOST_VERSION: usize = 64;

/// Most bytes of an image's own output to carry into a refusal.
const MOST_STDERR: usize = 500;

/// What an image wrote, made fit to put in an answer: the request chooses the
/// image, so its output is neither trusted to be short nor to be printable.
fn readable(stderr: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(stderr)
        .chars()
        .map(|c| {
            if c == '\n' || c == '\t' || !c.is_control() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let text = text.trim();
    match text.char_indices().nth(MOST_STDERR) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Read a probe's output, or say why the image's facts could not be determined.
// spec: PGCL#images
pub fn parse_probe(output: &ExecOutput) -> Result<ImageFacts, String> {
    if output.exit_code != 0 {
        return Err(format!(
            "the image's PostgreSQL could not be run (exit {}): {}",
            output.exit_code,
            readable(&output.stderr)
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let version_line = lines.next().unwrap_or_default();
    let version = parse_version_line(version_line).ok_or_else(|| {
        format!(
            "the image's PostgreSQL version could not be read from {:?}",
            readable(version_line.as_bytes())
        )
    })?;
    let major = major_of(&version)
        .ok_or_else(|| format!("the major version of PostgreSQL {version} could not be read"))?;
    let id = |what: &str, line: Option<&str>| {
        line.and_then(|l| l.trim().parse::<u32>().ok())
            .ok_or_else(|| format!("the image's postgres {what} could not be read"))
    };
    let uid = id("user", lines.next())?;
    let gid = id("group", lines.next())?;
    // The cluster runs as this user and its storage is given to it.
    if uid == 0 || gid == 0 {
        return Err(format!(
            "the image's postgres user is root ({uid}:{gid}), and a cluster does not run as root"
        ));
    }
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
    // The image writes this, and it is carried into answers.
    (version.len() <= MOST_VERSION && version.chars().all(|c| c.is_ascii_graphic()))
        .then(|| version.to_owned())
}

/// The major version of a PostgreSQL version: its leading number, as in `18`
/// of `18.1` or `19` of `19beta1`.
fn major_of(version: &str) -> Option<u32> {
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|&m| m > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGCL#images
    #[test]
    fn the_probe_container_reaches_nothing_and_adds_no_privilege() {
        let spec = probe_spec("postgres:18");

        assert_eq!(spec.network, "none");
        assert!(spec.extra_caps.is_empty());
        assert!(!spec.writable_rootfs);
        assert!(spec.mounts.is_empty());
        assert!(spec.env.is_empty());
        assert!(spec.hosts.is_empty());
        assert!(spec.dns_servers.is_empty());
        assert_eq!(spec.pids_limit, 64);
        assert_eq!(spec.user.as_deref(), Some("65534:65534"));
    }

    // spec: PGCL#images
    #[test]
    fn an_image_whose_postgres_is_root_is_refused() {
        for ids in ["0\n26\n", "26\n0\n", "0\n0\n"] {
            let output = ExecOutput::ok(format!("postgres (PostgreSQL) 18.1\n{ids}"));
            let refused = parse_probe(&output).unwrap_err();
            assert!(refused.contains("root"), "{ids:?} was not refused as root");
        }
    }

    // spec: PGCL#images
    #[test]
    fn a_version_too_long_to_be_one_is_not_read() {
        let output = ExecOutput::ok(format!(
            "postgres (PostgreSQL) 18.{}\n26\n26\n",
            "1".repeat(100)
        ));
        let refused = parse_probe(&output).unwrap_err();
        assert!(refused.len() < 700);
    }

    // spec: PGCL#images
    #[test]
    fn a_version_carrying_control_characters_is_not_read() {
        let output = ExecOutput::ok("postgres (PostgreSQL) 18.1\u{1b}[2J\n26\n26\n");
        let refused = parse_probe(&output).unwrap_err();
        assert!(!refused.contains('\u{1b}'));
    }

    // spec: PGCL#images
    #[test]
    fn an_images_own_output_is_cut_down_and_made_printable() {
        let noisy = format!("boom\x1b[31m\u{0}{}", "x".repeat(600));
        let failed = ExecOutput {
            exit_code: 1,
            stdout: Vec::new(),
            stderr: noisy.into_bytes(),
        };

        let message = parse_probe(&failed).unwrap_err();
        assert!(message.contains("boom"));
        assert!(!message.contains('\u{1b}'));
        assert!(!message.contains('\u{0}'));
        assert!(message.ends_with('…'));
        assert!(message.chars().count() < 600, "{}", message.chars().count());
    }

    // spec: PGCL#images
    #[test]
    fn a_debian_build_is_read() {
        let facts = parse_probe(&ExecOutput::ok(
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
        assert!(parse_probe(&ExecOutput::ok("nginx version: 1.27\n0\n0\n")).is_err());
        assert!(parse_probe(&ExecOutput::ok("postgres (PostgreSQL) 18.1\n")).is_err());
    }
}
