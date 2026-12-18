//! The storage options every `podman run` the runtime starts carries so that a
//! container with an ID-mapped user namespace can have its root filesystem
//! mounted.
//!
//! A container with ID mappings has its image layers mounted ID-mapped, and
//! some kernels refuse an overlay mount whose lower layers carry different
//! mappings unless the overlay's inode index and NFS export are off. Podman
//! takes the mount options for the overlay driver as one setting, so the two
//! are added to the host's own rather than replacing them.

use tokio::{process::Command, sync::OnceCell};

/// The options the overlay mount needs off, and the value that turns each off.
const REQUIRED: [(&str, &str); 2] = [("index", "off"), ("nfs_export", "off")];

static HOST_MOUNT_OPTIONS: OnceCell<Option<String>> = OnceCell::const_new();

/// `host`, the overlay mount options the host has configured, with the options
/// an ID-mapped mount needs set. An option of the host's own for one of those
/// is replaced, and every other is kept in its place.
fn merged_mount_options(host: &str) -> String {
    let mut options: Vec<String> = host
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty())
        .filter(|option| {
            let name = option.split('=').next().unwrap_or(option);
            !REQUIRED.iter().any(|(required, _)| *required == name)
        })
        .map(str::to_owned)
        .collect();
    options.extend(
        REQUIRED
            .iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    options.join(",")
}

/// The overlay mount options the host's podman is configured with, or `None`
/// where its storage driver is not overlay.
async fn host_mount_options() -> Result<Option<String>, String> {
    let output = Command::new("podman")
        .args([
            "info",
            "--format",
            "{{.Store.GraphDriverName}}\n{{index .Store.GraphOptions \"overlay.mountopt\"}}",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("cannot run podman info: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "podman info failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("overlay") {
        return Ok(None);
    }
    Ok(Some(lines.next().unwrap_or_default().trim().to_owned()))
}

/// The global podman arguments that go between `podman` and its subcommand.
///
/// Empty where the storage driver is not overlay. A host whose options cannot
/// be read is an error, not an empty answer: starting without the options
/// would fail on the hosts that need them, and the next attempt asks again.
// spec: LINUX#supervised-units
pub(crate) async fn podman_global_args() -> Result<Vec<String>, String> {
    let host = HOST_MOUNT_OPTIONS
        .get_or_try_init(host_mount_options)
        .await?;
    Ok(match host {
        Some(host) => vec![
            "--storage-opt".to_owned(),
            format!("overlay.mountopt={}", merged_mount_options(host)),
        ],
        None => Vec::new(),
    })
}

/// `argv`, a command line with the program first, with `global` placed straight
/// after the program.
pub(crate) fn with_global_args(argv: &[String], global: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len() + global.len());
    out.extend(argv.first().cloned());
    out.extend_from_slice(global);
    out.extend(argv.iter().skip(1).cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: LINUX#supervised-units
    #[test]
    fn the_host_options_are_kept_and_the_required_ones_added() {
        assert_eq!(
            merged_mount_options("nodev,metacopy=on"),
            "nodev,metacopy=on,index=off,nfs_export=off"
        );
        assert_eq!(merged_mount_options(""), "index=off,nfs_export=off");
    }

    // spec: LINUX#supervised-units
    #[test]
    fn a_host_option_for_a_required_one_is_replaced_not_repeated() {
        assert_eq!(
            merged_mount_options("nodev,index=on,metacopy=on,nfs_export=on"),
            "nodev,metacopy=on,index=off,nfs_export=off"
        );
    }

    #[test]
    fn global_arguments_follow_the_program() {
        let argv = ["podman", "run", "--rm"].map(str::to_owned);
        let global = ["--storage-opt", "x"].map(str::to_owned);
        assert_eq!(
            with_global_args(&argv, &global),
            ["podman", "--storage-opt", "x", "run", "--rm"]
        );
        assert_eq!(with_global_args(&argv, &[]), argv);
    }
}
