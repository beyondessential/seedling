//! What every `podman run` of the runtime's carries for the host it runs on,
//! whichever way it is started: under supervision, as a shell session, or to
//! completion.

use crate::{apparmor, overlay_mount};

/// `argv`, a whole `podman run` command line with the program first, with what
/// this host needs added.
// spec: LINUX#supervised-units
// spec: ACTU#container-confinement
pub(crate) async fn for_this_host(argv: &[String]) -> Result<Vec<String>, String> {
    let global = overlay_mount::podman_global_args().await?;
    let options = apparmor::podman_run_options().await;
    with_args(argv, &global, &options)
}

/// `argv` with `global` placed straight after the program, and `options`
/// straight after the subcommand.
fn with_args(
    argv: &[String],
    global: &[String],
    options: &[String],
) -> Result<Vec<String>, String> {
    let [program, subcommand, rest @ ..] = argv else {
        return Err(format!("not a podman run command: {argv:?}"));
    };
    if subcommand != "run" {
        return Err(format!("not a podman run command: podman {subcommand}"));
    }
    let mut out = Vec::with_capacity(argv.len() + global.len() + options.len());
    out.push(program.clone());
    out.extend_from_slice(global);
    out.push(subcommand.clone());
    out.extend_from_slice(options);
    out.extend_from_slice(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: LINUX#supervised-units
    // spec: ACTU#container-confinement
    #[test]
    fn arguments_go_after_the_program_and_options_after_the_subcommand() {
        let argv = ["podman", "run", "--rm", "image", "run"].map(str::to_owned);
        let global = ["--storage-opt", "x"].map(str::to_owned);
        let options = ["--security-opt", "apparmor=y"].map(str::to_owned);
        assert_eq!(
            with_args(&argv, &global, &options).unwrap(),
            [
                "podman",
                "--storage-opt",
                "x",
                "run",
                "--security-opt",
                "apparmor=y",
                "--rm",
                "image",
                "run"
            ]
        );
        assert_eq!(with_args(&argv, &[], &[]).unwrap(), argv);
    }

    #[test]
    fn a_command_that_is_not_a_run_is_refused() {
        for argv in [vec!["podman"], vec!["podman", "exec", "run"]] {
            let argv: Vec<String> = argv.into_iter().map(str::to_owned).collect();
            assert!(with_args(&argv, &[], &[]).is_err());
        }
    }
}
