//! Whether the host confines containers with AppArmor, and whether the
//! profile the runtime starts its own under is there to name.

use std::io;

use seedling_core::system::types::Confinement;

/// The profile every container the runtime starts is confined under, installed
/// from `etc/apparmor.d/`.
// spec: LINUX#container-confinement
const PROFILE: &str = "seedling-container";

/// The kernel's own word on whether AppArmor is on, absent from a kernel
/// without it.
const ENABLED: &str = "/sys/module/apparmor/parameters/enabled";

/// Every profile loaded, one to a line as `<name> (<mode>)`.
const LOADED: &str = "/sys/kernel/security/apparmor/profiles";

/// What `enabled` and `loaded`, the kernel's two files as they were read, say
/// about the host.
// spec: LINUX#container-confinement
fn confinement_from(
    enabled: io::Result<String>,
    loaded: io::Result<String>,
) -> Result<Confinement, String> {
    match enabled {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Confinement::NotEnforced),
        Err(e) => {
            return Err(format!(
                "whether AppArmor is enabled: cannot read {ENABLED}: {e}"
            ));
        }
        Ok(answer) => match answer.trim() {
            "Y" => {}
            "N" => return Ok(Confinement::NotEnforced),
            other => {
                return Err(format!(
                    "whether AppArmor is enabled: {ENABLED} holds {other:?}"
                ));
            }
        },
    }
    // With AppArmor on, a missing list is a security filesystem that is not
    // mounted, not a kernel with no profiles.
    let loaded = loaded.map_err(|e| {
        format!("whether the AppArmor profile {PROFILE} is loaded: cannot read {LOADED}: {e}")
    })?;
    let present = loaded
        .lines()
        .filter_map(|line| line.rsplit_once(" ("))
        .any(|(name, _)| name == PROFILE);
    Ok(if present {
        Confinement::Loaded
    } else {
        Confinement::Missing {
            policy: format!("the AppArmor profile {PROFILE}"),
        }
    })
}

/// Read from the kernel how the host stands. An `Err` says what could not be
/// established and why.
pub(crate) async fn confinement() -> Result<Confinement, String> {
    confinement_from(
        tokio::fs::read_to_string(ENABLED).await,
        tokio::fs::read_to_string(LOADED).await,
    )
}

/// The `podman run` options that confine a container on a host that stands as
/// `found`. Naming a profile that is not loaded fails the container, so
/// anything short of finding it leaves Podman to its default.
// spec: ACTU#container-confinement
fn options_for(found: &Result<Confinement, String>) -> Vec<String> {
    match found {
        Ok(Confinement::Loaded) => vec!["--security-opt".to_owned(), format!("apparmor={PROFILE}")],
        Ok(Confinement::NotEnforced | Confinement::Missing { .. }) | Err(_) => Vec::new(),
    }
}

/// The `podman run` options that confine a container started now.
pub(crate) async fn podman_run_options() -> Vec<String> {
    options_for(&confinement().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHERS: &str = "crun (unconfined)\ncontainers-default-0.67.1 (enforce)\n";

    fn read(content: &str) -> io::Result<String> {
        Ok(content.to_owned())
    }

    fn failed(kind: io::ErrorKind) -> io::Result<String> {
        Err(kind.into())
    }

    // spec: LINUX#container-confinement
    #[test]
    fn a_host_without_apparmor_enforces_no_policy() {
        for enabled in [failed(io::ErrorKind::NotFound), read("N\n")] {
            let found = confinement_from(enabled, failed(io::ErrorKind::NotFound));
            assert_eq!(found, Ok(Confinement::NotEnforced));
            assert!(options_for(&found).is_empty());
        }
    }

    // spec: ACTU#container-confinement
    #[test]
    fn a_loaded_profile_is_named() {
        let found = confinement_from(read("Y\n"), read(&format!("{OTHERS}{PROFILE} (enforce)\n")));
        assert_eq!(found, Ok(Confinement::Loaded));
        assert_eq!(
            options_for(&found),
            ["--security-opt", "apparmor=seedling-container"]
        );
    }

    // spec: ACTU#container-confinement
    #[test]
    fn a_missing_profile_leaves_the_default_in_place() {
        // Only the profile of exactly that name counts.
        for loaded in [
            OTHERS.to_owned(),
            format!(
                "{PROFILE}-old (enforce)\nold-{PROFILE} (enforce)\n{PROFILE}//child (enforce)\n"
            ),
        ] {
            let found = confinement_from(read("Y\n"), read(&loaded));
            assert!(
                matches!(&found, Ok(Confinement::Missing { policy }) if policy.contains(PROFILE)),
                "{found:?}"
            );
            assert!(options_for(&found).is_empty());
        }
    }

    // spec: ACTU#container-confinement
    #[test]
    fn what_cannot_be_read_is_undetermined_not_missing() {
        for (enabled, loaded) in [
            (failed(io::ErrorKind::PermissionDenied), read(OTHERS)),
            (read("maybe\n"), read(OTHERS)),
            (read("Y\n"), failed(io::ErrorKind::PermissionDenied)),
            (read("Y\n"), failed(io::ErrorKind::NotFound)),
        ] {
            let found = confinement_from(enabled, loaded);
            assert!(found.is_err(), "{found:?}");
            assert!(options_for(&found).is_empty());
        }
    }

    // spec: LINUX#container-confinement
    #[test]
    fn the_shipped_profile_has_the_name_and_matches_itself_anywhere_in_a_stack() {
        let shipped = include_str!("../../../etc/apparmor.d/seedling-container");
        assert!(shipped.contains(&format!("\nprofile {PROFILE} ")));
        let peer = format!(r#"peer="{{,**//&}}{PROFILE}{{,//&**}}","#);
        assert!(shipped.contains(&format!("  signal (send,receive) {peer}")));
        assert!(shipped.contains(&format!("  ptrace (trace,read) {peer}")));
    }
}
