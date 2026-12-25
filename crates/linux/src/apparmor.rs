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

/// The modes in which a loaded profile denies what it specifies. A profile in
/// any other mode is loaded and denies nothing, a mode not known here among
/// them: the kernel gains modes over time, and reading an unfamiliar one as
/// enforcement would report protection the containers do not have.
// spec: LINUX#container-confinement
const ENFORCING: [&str; 2] = ["enforce", "kill"];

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
    let mode = loaded.lines().find_map(|line| {
        let (name, mode) = line.rsplit_once(" (")?;
        (name == PROFILE).then(|| mode.trim_end_matches(')').to_owned())
    });
    Ok(match mode {
        Some(mode) if ENFORCING.contains(&mode.as_str()) => Confinement::Enforcing,
        Some(mode) => Confinement::NotEnforcing {
            policy: PROFILE.to_owned(),
            mode,
        },
        None => Confinement::NotLoaded {
            policy: PROFILE.to_owned(),
        },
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
/// anything short of finding it leaves Podman to its default. A profile loaded
/// in a mode that denies nothing is named all the same: an operator who put it
/// in that mode is watching what it would deny, and Podman's default would
/// deny the signals this profile exists to allow.
// spec: ACTU#container-confinement
fn options_for(found: &Result<Confinement, String>) -> Vec<String> {
    match found {
        Ok(Confinement::Enforcing | Confinement::NotEnforcing { .. }) => {
            vec!["--security-opt".to_owned(), format!("apparmor={PROFILE}")]
        }
        Ok(Confinement::NotEnforced | Confinement::NotLoaded { .. }) | Err(_) => Vec::new(),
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
        for mode in ENFORCING {
            let found =
                confinement_from(read("Y\n"), read(&format!("{OTHERS}{PROFILE} ({mode})\n")));
            assert_eq!(found, Ok(Confinement::Enforcing));
            assert_eq!(
                options_for(&found),
                ["--security-opt", "apparmor=seedling-container"]
            );
        }
    }

    // spec: LINUX#container-confinement
    #[test]
    fn a_profile_in_a_mode_that_denies_nothing_is_named_and_reported() {
        // A mode the kernel gains later counts with complain, not with enforce.
        for mode in ["complain", "unconfined", "a-mode-from-a-later-kernel"] {
            let found =
                confinement_from(read("Y\n"), read(&format!("{OTHERS}{PROFILE} ({mode})\n")));
            assert_eq!(
                found,
                Ok(Confinement::NotEnforcing {
                    policy: PROFILE.to_owned(),
                    mode: mode.to_owned(),
                })
            );
            assert_eq!(
                options_for(&found),
                ["--security-opt", "apparmor=seedling-container"],
                "falling back to Podman's default would deny the signals the profile allows"
            );
        }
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
            assert_eq!(
                found,
                Ok(Confinement::NotLoaded {
                    policy: PROFILE.to_owned(),
                })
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
