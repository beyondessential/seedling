//! Enrolling the host in Canopy, moving its registration between hosts, and
//! publishing its DNS names through Canopy.
//!
//! The runtime makes every Canopy request itself, under the registration these
//! commands give it.

use std::io::{self, IsTerminal, Read, Write};

use algae_cli::passphrases::{ExposeSecret, PassphraseArgs};
use bes_errors::one_line;
use clap::{ArgGroup, Subcommand};
use seedling_protocol::{
    canopy::{
        DnsSetParams, DnsStatus, DnsSuggestions, EnrolParams, ExportResult, ImportParams,
        RegistrationState, StatusResult,
    },
    client::OiClient,
};
use serde_json::json;

use super::print_result;

#[derive(Subcommand)]
pub(super) enum CanopyCommand {
    /// Show whether the host is enrolled, under which registration, how its
    /// contact with Canopy has gone, and which apps rely on it
    Status,
    /// Enrol the host with an enrolment ticket from Canopy
    Enrol {
        /// The ticket, as Canopy gives it; read from standard input when absent
        ticket: Option<String>,
        #[command(flatten)]
        passphrase: PassphraseArgs,
        /// Replace the registration the host is enrolled under; without it,
        /// nothing is sent while the host is enrolled
        #[arg(long)]
        yes: bool,
    },
    /// Take over a registration exported from another host
    Import {
        /// The export, as `canopy export` gives it; read from standard input
        /// when absent
        export: Option<String>,
        #[command(flatten)]
        passphrase: PassphraseArgs,
        /// Replace the registration the host is enrolled under; without it,
        /// nothing is sent while the host is enrolled
        #[arg(long)]
        yes: bool,
    },
    /// Withdraw the host's registration, faulting every app relying on Canopy
    Unenrol {
        /// Unenrol; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Export the host's registration, to import it on another host
    Export,
    /// Publish the host's DNS names through Canopy
    Dns {
        #[command(subcommand)]
        command: DnsCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum DnsCommand {
    /// Show the DNS addresses, whether publishing is on, and each hostname's
    /// state
    Status,
    /// Set the addresses the host's DNS names are published at
    #[command(group(
        ArgGroup::new("source")
            .required(true)
            .args(["addresses", "public", "local", "clear"])
    ))]
    Addresses {
        /// The addresses, IPv4 or IPv6, in order
        addresses: Vec<String>,
        /// Set them to the host's public addresses, as suggested
        #[arg(long)]
        public: bool,
        /// Set them to the host's local addresses, as suggested
        #[arg(long)]
        local: bool,
        /// Set no addresses
        #[arg(long)]
        clear: bool,
        /// Move the names already published; without it, nothing is sent while
        /// publishing is on
        #[arg(long)]
        yes: bool,
    },
    /// Show the host's public and local addresses, to set as DNS addresses
    Suggest,
    /// Ask Canopy about a hostname on the next report tick, without waiting
    /// out a refusal
    Retry {
        /// The hostname
        hostname: String,
    },
    /// Turn DNS publishing on
    Enable,
    /// Turn DNS publishing off, withdrawing every name published
    Disable {
        /// Withdraw them; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

const UNENROL_NOTICE: &str = "Unenrolling faults each app relying on Canopy, and no certificate \
     will be obtained or renewed through Canopy until the host is enrolled again.";

/// What an unenrolment or a new registration leaves of the names published.
// spec: CLI#canopy
fn stays_published(status: &Result<DnsStatus, String>) -> Option<String> {
    match status {
        Ok(status) => {
            let names = accepted_names(status);
            (!names.is_empty()).then(|| {
                format!(
                    "These DNS names stay published in Canopy, and this host will neither \
                     refresh nor withdraw them: {}.",
                    names.join(", ")
                )
            })
        }
        Err(e) => Some(format!(
            "Cannot tell whether DNS names published in Canopy would be left there ({e})."
        )),
    }
}

/// The hostnames Canopy has accepted a registration of, or may have.
// spec: CDNS#records
fn accepted_names(status: &DnsStatus) -> Vec<&str> {
    status
        .names
        .iter()
        .filter(|n| n.held)
        .map(|n| n.hostname.as_str())
        .collect()
}

async fn fetch<T: serde::de::DeserializeOwned>(
    client: &OiClient,
    method: &str,
    what: &str,
) -> Result<T, String> {
    client
        .request(method, json!({}))
        .await
        .map_err(|e| e.to_string())
        .and_then(|value| {
            serde_json::from_value::<T>(value)
                .map_err(|e| format!("unreadable {what} from the server: {e}"))
        })
}

async fn dns_status(client: &OiClient) -> Result<DnsStatus, String> {
    fetch(client, "/canopy/dns/status", "DNS status").await
}

fn refuse(notice: &str) -> ! {
    eprintln!("{notice}");
    std::process::exit(1);
}

pub(super) async fn dispatch(client: &OiClient, cmd: CanopyCommand) {
    match cmd {
        // spec: CLI#canopy
        CanopyCommand::Status => {
            print_result(client.request("/canopy/status", json!({})).await);
        }
        // spec: CLI#canopy
        CanopyCommand::Enrol {
            ticket,
            passphrase,
            yes,
        } => {
            refuse_replacing_unconfirmed(client, yes, "Enrolling").await;
            let ticket = or_exit(given_or_stdin(ticket, "ticket").await);
            let passphrase = or_exit(passphrase_from(&passphrase, ask_on_terminal).await);
            let params = EnrolParams { ticket, passphrase };
            print_result(
                client
                    .request("/canopy/enrol", serde_json::to_value(params).unwrap())
                    .await,
            );
        }
        // spec: CLI#canopy
        CanopyCommand::Import {
            export,
            passphrase,
            yes,
        } => {
            refuse_replacing_unconfirmed(client, yes, "Importing").await;
            let export = or_exit(given_or_stdin(export, "export").await);
            let passphrase = or_exit(passphrase_from(&passphrase, ask_on_terminal).await);
            let params = ImportParams { export, passphrase };
            print_result(
                client
                    .request("/canopy/import", serde_json::to_value(params).unwrap())
                    .await,
            );
        }
        // spec: CLI#canopy
        CanopyCommand::Unenrol { yes } => {
            if !yes {
                let mut notice = UNENROL_NOTICE.to_owned();
                if let Some(names) = stays_published(&dns_status(client).await) {
                    notice = format!("{notice} {names}");
                }
                refuse(&format!("{notice} Run again with --yes to unenrol."));
            }
            print_result(client.request("/canopy/unenrol", json!({})).await);
        }
        // spec: CLI#canopy
        CanopyCommand::Export => {
            let result = client
                .request("/canopy/export", json!({}))
                .await
                .map_err(|e| e.to_string())
                .and_then(|value| {
                    serde_json::from_value::<ExportResult>(value)
                        .map_err(|e| format!("unreadable export from the server: {e}"))
                });
            or_exit(
                write_export(&or_exit(result), &mut io::stdout(), &mut io::stderr())
                    .map_err(|e| format!("writing the export: {e}")),
            );
        }
        CanopyCommand::Dns { command } => dispatch_dns(client, command).await,
    }
}

async fn dispatch_dns(client: &OiClient, cmd: DnsCommand) {
    match cmd {
        // spec: CLI#canopy-dns-names
        DnsCommand::Status => {
            print_result(client.request("/canopy/dns/status", json!({})).await);
        }
        // spec: CLI#canopy-dns-names
        DnsCommand::Addresses {
            addresses,
            public,
            local,
            clear,
            yes,
        } => {
            let addresses = if public || local {
                let suggested: DnsSuggestions =
                    or_exit(fetch(client, "/canopy/dns/suggest", "suggestions").await);
                let (list, which) = if public {
                    (suggested.public, "public")
                } else {
                    (suggested.local, "local")
                };
                if list.is_empty() {
                    refuse(&format!("No {which} address is known to suggest."));
                }
                list
            } else if clear {
                Vec::new()
            } else {
                addresses
            };
            if !yes {
                let status = or_exit(dns_status(client).await.map_err(|e| {
                    format!(
                        "cannot tell whether DNS publishing is on ({e}); \
                         run again with --yes to set the addresses anyway"
                    )
                }));
                if let Some(notice) = moving_notice(&status, &addresses) {
                    refuse(&notice);
                }
            }
            let params = DnsSetParams {
                addresses: Some(addresses),
                enabled: None,
            };
            let status = or_exit(
                client
                    .request("/canopy/dns/set", serde_json::to_value(params).unwrap())
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|v| {
                        serde_json::from_value::<DnsStatus>(v)
                            .map_err(|e| format!("unreadable DNS status from the server: {e}"))
                    }),
            );
            println!("{}", addresses_as_set(&status));
        }
        // spec: CLI#canopy-dns-names
        DnsCommand::Suggest => {
            let suggested: DnsSuggestions =
                or_exit(fetch(client, "/canopy/dns/suggest", "suggestions").await);
            println!("{}", suggestions_text(&suggested));
        }
        // spec: CLI#canopy-dns-names
        DnsCommand::Retry { hostname } => {
            print_result(
                client
                    .request("/canopy/dns/retry", json!({ "hostname": hostname }))
                    .await,
            );
        }
        // spec: CLI#canopy-dns-names
        DnsCommand::Enable => {
            print_result(
                client
                    .request("/canopy/dns/set", json!({ "enabled": true }))
                    .await,
            );
        }
        // spec: CLI#canopy-dns-names
        DnsCommand::Disable { yes } => {
            if !yes {
                let notice = match dns_status(client).await {
                    Ok(status) => withdrawal_notice(&status),
                    Err(e) => format!(
                        "Cannot tell which DNS names turning publishing off would withdraw ({e})."
                    ),
                };
                refuse(&format!(
                    "{notice} Run again with --yes to turn DNS publishing off."
                ));
            }
            print_result(
                client
                    .request("/canopy/dns/set", json!({ "enabled": false }))
                    .await,
            );
        }
    }
}

/// What setting `addresses` would do to the names published, when publishing
/// is on and it needs confirming.
// spec: CLI#canopy-dns-names
fn moving_notice(status: &DnsStatus, addresses: &[String]) -> Option<String> {
    if !status.enabled {
        return None;
    }
    if addresses.is_empty() {
        return Some(
            "DNS publishing is on and needs at least one address, so the addresses cannot be \
             cleared. Turn it off first with `seedling-ctl canopy dns disable`."
                .to_owned(),
        );
    }
    let names = accepted_names(status);
    let moving = if names.is_empty() {
        "No DNS name is published in Canopy yet, so none moves".to_owned()
    } else {
        format!(
            "These DNS names will move to {}: {}",
            addresses.join(", "),
            names.join(", ")
        )
    };
    Some(format!(
        "DNS publishing is on. {moving}. Run again with --yes to set the addresses."
    ))
}

/// What turning publishing off would withdraw.
// spec: CLI#canopy-dns-names
fn withdrawal_notice(status: &DnsStatus) -> String {
    let names = accepted_names(status);
    if names.is_empty() {
        return "No DNS name is published in Canopy, so none is withdrawn.".to_owned();
    }
    format!(
        "These DNS names will be withdrawn from Canopy, which will stop publishing them, and \
         will no longer resolve in public DNS unless something other than Canopy publishes \
         them: {}.",
        names.join(", ")
    )
}

/// The DNS addresses as set, each mismatched one marked.
// spec: CLI#canopy-dns-names
fn addresses_as_set(status: &DnsStatus) -> String {
    if status.addresses.is_empty() {
        return "DNS addresses: none".to_owned();
    }
    let lines: Vec<String> = status
        .addresses
        .iter()
        .map(|a| {
            if a.mismatched {
                format!("  {} (mismatched)", a.address)
            } else {
                format!("  {}", a.address)
            }
        })
        .collect();
    format!("DNS addresses:\n{}", lines.join("\n"))
}

/// The suggested addresses, each with the command that sets them.
// spec: CLI#canopy-dns-names
fn suggestions_text(suggested: &DnsSuggestions) -> String {
    let mut out = Vec::new();
    for (label, list, flag) in [
        ("Public", &suggested.public, "--public"),
        ("Local", &suggested.local, "--local"),
    ] {
        if list.is_empty() {
            out.push(format!("{label}: none known"));
        } else {
            out.push(format!(
                "{label}: {}\n  seedling-ctl canopy dns addresses {flag}",
                list.join(", ")
            ));
        }
    }
    out.join("\n")
}

/// The export alone on `out`, and the passphrase with its advice on `err`.
fn write_export(
    result: &ExportResult,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<()> {
    writeln!(out, "{}", result.export)?;
    writeln!(
        err,
        "Passphrase: {}\n\
         Carry the export and this passphrase to the other host by separate channels.",
        result.passphrase
    )
}

/// Unless confirmed, ask the server whether the host is enrolled, and exit
/// without sending anything when it is or when that cannot be told.
async fn refuse_replacing_unconfirmed(client: &OiClient, yes: bool, doing: &str) {
    if yes {
        return;
    }
    let status = client
        .request("/canopy/status", json!({}))
        .await
        .map_err(|e| e.to_string())
        .and_then(|value| {
            serde_json::from_value::<StatusResult>(value)
                .map_err(|e| format!("unreadable status from the server: {e}"))
        });
    let refusal = match status {
        Ok(status) => replacement_notice(&status, doing),
        Err(e) => Some(format!(
            "Cannot tell whether the host is enrolled ({e}). \
             Run again with --yes to replace any registration it holds."
        )),
    };
    if let Some(refusal) = refusal {
        // spec: CLI#canopy
        match stays_published(&dns_status(client).await) {
            Some(names) => refuse(&format!("{refusal} {names}")),
            None => refuse(&refusal),
        }
    }
}

/// What a new registration would replace, or `None` when the host is not
/// enrolled and nothing would be.
fn replacement_notice(status: &StatusResult, doing: &str) -> Option<String> {
    let current = match (status.state, &status.server_id) {
        (RegistrationState::NotEnrolled, _) => return None,
        (RegistrationState::Unreadable, _) => {
            return Some(format!(
                "The host holds a Canopy registration that cannot be read. {doing} replaces it. \
                 Run again with --yes to replace it."
            ));
        }
        (RegistrationState::Enrolled, server_id) => server_id,
    };
    let current = match current {
        Some(id) => format!("server {id}"),
        None => "a server the status does not name".to_owned(),
    };
    Some(format!(
        "The host is enrolled as {current}. {doing} replaces that registration. \
         Run again with --yes to replace it."
    ))
}

/// The argument given, or else everything on standard input, trimmed.
async fn given_or_stdin(given: Option<String>, what: &'static str) -> Result<String, String> {
    let text = match given {
        Some(text) => text,
        None => tokio::task::spawn_blocking(move || {
            let mut stdin = std::io::stdin();
            if stdin.is_terminal() {
                eprintln!("Paste the {what}, then end the input (Ctrl-D):");
            }
            let mut buf = String::new();
            stdin
                .read_to_string(&mut buf)
                .map(|_| buf)
                .map_err(|e| format!("reading the {what} from standard input: {e}"))
        })
        .await
        .map_err(|e| format!("reading the {what} from standard input: {e}"))??,
    };
    nonempty(&text, what)
}

fn nonempty(text: &str, what: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        Err(format!(
            "no {what} given, either as an argument or on standard input"
        ))
    } else {
        Ok(text.to_owned())
    }
}

/// The passphrase from whichever option gave it, or else asked for with
/// `prompt`, which is [`ask_on_terminal`] outside tests.
///
/// Clap refuses the two options together. The prompt is not left to
/// `PassphraseArgs`: it looks for a terminal on standard input, which holds
/// the ticket when none is given as an argument, and may show a graphical
/// dialog instead.
async fn passphrase_from(
    args: &PassphraseArgs,
    prompt: impl FnOnce() -> io::Result<String> + Send + 'static,
) -> Result<String, String> {
    if args.passphrase_path.is_some() || args.insecure_passphrase.is_some() {
        return args
            .require_phrase()
            .await
            .map(|phrase| phrase.expose_secret().to_owned())
            .map_err(|e| one_line(&e).without_locations().to_string());
    }
    tokio::task::spawn_blocking(|| {
        prompt().map_err(|e| {
            format!(
                "cannot ask for the passphrase on a terminal ({e}). \
                 Give it with --passphrase-path <file> or --insecure-passphrase <passphrase>."
            )
        })
    })
    .await
    .map_err(|e| format!("asking for the passphrase: {e}"))?
}

/// Asks on the controlling terminal, failing when there is none.
fn ask_on_terminal() -> io::Result<String> {
    rpassword::prompt_password("Passphrase: ")
}

fn or_exit<T>(result: Result<T, String>) -> T {
    result.unwrap_or_else(|e| {
        tracing::error!("{e}");
        std::process::exit(1);
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: CanopyCommand,
    }

    fn status(state: RegistrationState, server_id: Option<&str>) -> StatusResult {
        StatusResult {
            state,
            server_id: server_id.map(str::to_owned),
            device_id: None,
            api_url: None,
            enrolled_at: None,
            last_contact: None,
            last_reports: None,
            applications: vec![],
        }
    }

    // spec: CLI#canopy
    #[test]
    fn enrolling_over_a_registration_names_the_server_it_replaces() {
        let notice = replacement_notice(
            &status(RegistrationState::Enrolled, Some("srv-1")),
            "Enrolling",
        )
        .expect("an enrolled host is refused");
        assert!(notice.contains("srv-1"), "{notice}");
        assert!(notice.contains("--yes"), "{notice}");
        assert_eq!(
            replacement_notice(&status(RegistrationState::NotEnrolled, None), "Enrolling"),
            None
        );
    }

    // spec: CLI#canopy
    #[test]
    fn a_registration_that_cannot_be_read_is_refused_without_yes() {
        let notice = replacement_notice(&status(RegistrationState::Unreadable, None), "Importing")
            .expect("an unreadable registration is refused");
        assert!(notice.contains("cannot be read"), "{notice}");
        assert!(notice.contains("--yes"), "{notice}");
    }

    // spec: CLI#canopy
    #[test]
    fn an_enrolled_host_without_a_server_id_is_still_refused() {
        assert!(
            replacement_notice(&status(RegistrationState::Enrolled, None), "Importing").is_some()
        );
    }

    // spec: CLI#canopy
    #[test]
    fn enrol_takes_the_ticket_and_a_passphrase_file() {
        let cli = TestCli::try_parse_from(["t", "enrol", "dGlja2V0", "-P", "/run/pass", "--yes"])
            .expect("parses");
        let CanopyCommand::Enrol {
            ticket,
            passphrase,
            yes,
        } = cli.cmd
        else {
            panic!("not enrol");
        };
        assert_eq!(ticket.as_deref(), Some("dGlja2V0"));
        assert_eq!(
            passphrase.passphrase_path.as_deref(),
            Some(std::path::Path::new("/run/pass"))
        );
        assert!(yes);
    }

    // spec: CLI#canopy
    #[test]
    fn import_reads_standard_input_when_no_export_is_given() {
        let cli = TestCli::try_parse_from(["t", "import"]).expect("parses");
        let CanopyCommand::Import {
            export,
            passphrase,
            yes,
        } = cli.cmd
        else {
            panic!("not import");
        };
        assert_eq!(export, None);
        assert!(passphrase.passphrase_path.is_none());
        assert!(passphrase.insecure_passphrase.is_none());
        assert!(!yes);
    }

    // spec: CLI#canopy
    #[test]
    fn both_passphrase_sources_are_refused() {
        for sub in ["enrol", "import"] {
            assert!(
                TestCli::try_parse_from([
                    "t",
                    sub,
                    "x",
                    "-P",
                    "/run/pass",
                    "--insecure-passphrase",
                    "hunter2",
                ])
                .is_err(),
                "{sub}"
            );
        }
    }

    fn passphrase_args(args: &[&str]) -> PassphraseArgs {
        let cli = TestCli::try_parse_from(["t", "enrol", "x"].iter().chain(args)).unwrap();
        let CanopyCommand::Enrol { passphrase, .. } = cli.cmd else {
            panic!("not enrol");
        };
        passphrase
    }

    fn never_asked() -> io::Result<String> {
        panic!("asked on the terminal although an option gave the passphrase")
    }

    // spec: CLI#canopy
    #[tokio::test]
    async fn a_passphrase_file_is_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pass");
        std::fs::write(&path, "  correct horse \n").unwrap();
        let args = passphrase_args(&["-P", path.to_str().unwrap()]);
        assert_eq!(
            passphrase_from(&args, never_asked).await.as_deref(),
            Ok("correct horse")
        );
    }

    // spec: CLI#canopy
    #[tokio::test]
    async fn an_insecure_passphrase_is_taken_as_given() {
        let args = passphrase_args(&["--insecure-passphrase", " spaced "]);
        assert_eq!(
            passphrase_from(&args, never_asked).await.as_deref(),
            Ok(" spaced ")
        );
    }

    // spec: CLI#canopy
    #[tokio::test]
    async fn no_passphrase_and_no_terminal_says_how_to_give_one() {
        let no_terminal = || Err(io::Error::new(io::ErrorKind::NotFound, "no tty"));
        let err = passphrase_from(&passphrase_args(&[]), no_terminal)
            .await
            .unwrap_err();
        assert!(err.contains("--passphrase-path"), "{err}");
        assert!(err.contains("--insecure-passphrase"), "{err}");
    }

    // spec: CLI#canopy
    #[test]
    fn an_export_goes_to_standard_output_and_its_passphrase_to_standard_error() {
        let result = ExportResult {
            export: "ZXhwb3J0".to_owned(),
            passphrase: "seven words of passphrase".to_owned(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        write_export(&result, &mut out, &mut err).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "ZXhwb3J0\n");
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("seven words of passphrase"), "{err}");
        assert!(err.contains("separate channels"), "{err}");
        assert!(!err.contains("ZXhwb3J0"), "{err}");
    }

    fn dns(args: &[&str]) -> Result<DnsCommand, clap::Error> {
        TestCli::try_parse_from(["t", "dns"].iter().chain(args)).map(|cli| match cli.cmd {
            CanopyCommand::Dns { command } => command,
            _ => panic!("not dns"),
        })
    }

    // spec: CLI#canopy-dns-names
    #[test]
    fn addresses_come_from_exactly_one_source() {
        assert!(dns(&["addresses", "203.0.113.7", "2001:db8::7"]).is_ok());
        assert!(dns(&["addresses", "--public"]).is_ok());
        assert!(dns(&["addresses", "--local", "--yes"]).is_ok());
        assert!(dns(&["addresses", "--clear"]).is_ok());
        assert!(dns(&["addresses"]).is_err(), "nothing to set");
        assert!(dns(&["addresses", "--public", "203.0.113.7"]).is_err());
        assert!(dns(&["addresses", "--public", "--local"]).is_err());
        assert!(dns(&["addresses", "--clear", "203.0.113.7"]).is_err());
    }

    fn dns_status(enabled: bool, accepted: &[&str]) -> DnsStatus {
        use seedling_protocol::canopy::{DnsAccepted, DnsName, DnsNameState};
        DnsStatus {
            enabled,
            addresses: vec![],
            updated_at: None,
            names: ["other.example.com"]
                .iter()
                .chain(accepted)
                .map(|h| DnsName {
                    hostname: (*h).to_owned(),
                    apps: vec![],
                    site_ingresses: vec![],
                    state: DnsNameState::Published,
                    held: *h != "other.example.com",
                    accepted: (*h != "other.example.com").then(|| DnsAccepted {
                        addresses: vec![],
                        application_type: None,
                        at: jiff::Timestamp::UNIX_EPOCH,
                        published: true,
                    }),
                    last_attempt: None,
                    next_attempt: None,
                })
                .collect(),
        }
    }

    // spec: CLI#canopy-dns-names
    #[test]
    fn setting_addresses_while_publishing_needs_confirming_and_names_what_moves() {
        let addresses = vec!["198.51.100.1".to_owned()];
        assert_eq!(
            moving_notice(&dns_status(false, &["a.example.com"]), &addresses),
            None
        );
        let notice = moving_notice(&dns_status(true, &["a.example.com"]), &addresses).unwrap();
        assert!(notice.contains("a.example.com"), "{notice}");
        assert!(notice.contains("198.51.100.1"), "{notice}");
        assert!(!notice.contains("other.example.com"), "{notice}");
        assert!(notice.contains("--yes"), "{notice}");
    }

    // spec: CDNS#addresses
    #[test]
    fn clearing_addresses_while_publishing_is_refused_without_offering_yes() {
        let notice = moving_notice(&dns_status(true, &["a.example.com"]), &[]).unwrap();
        assert!(notice.contains("canopy dns disable"), "{notice}");
        assert!(!notice.contains("--yes"), "{notice}");
        assert_eq!(moving_notice(&dns_status(false, &[]), &[]), None);
    }

    // spec: CLI#canopy-dns-names
    #[test]
    fn turning_publishing_off_names_each_name_withdrawn() {
        let notice = withdrawal_notice(&dns_status(true, &["a.example.com", "b.example.com"]));
        assert!(notice.contains("a.example.com, b.example.com"), "{notice}");
        assert!(
            notice.contains("no longer resolve in public DNS"),
            "{notice}"
        );
        assert!(!notice.contains("other.example.com"), "{notice}");
        assert!(withdrawal_notice(&dns_status(true, &[])).contains("none is withdrawn"));
    }

    // spec: CLI#canopy
    #[test]
    fn unenrolling_or_replacing_says_the_names_stay_published() {
        let notice = stays_published(&Ok(dns_status(true, &["a.example.com"]))).unwrap();
        assert!(notice.contains("stay published in Canopy"), "{notice}");
        assert!(notice.contains("a.example.com"), "{notice}");
        assert_eq!(stays_published(&Ok(dns_status(true, &[]))), None);
        assert!(stays_published(&Err("down".into())).is_some());
    }

    // spec: CLI#canopy-dns-names
    #[test]
    fn suggestions_carry_the_command_that_sets_them() {
        let text = suggestions_text(&DnsSuggestions {
            public: vec!["203.0.113.7".into()],
            local: vec![],
        });
        assert!(text.contains("203.0.113.7"), "{text}");
        assert!(text.contains("canopy dns addresses --public"), "{text}");
        assert!(text.contains("Local: none known"), "{text}");
    }

    #[test]
    fn input_is_trimmed_and_must_not_be_empty() {
        assert_eq!(nonempty("  abc\n", "ticket").as_deref(), Ok("abc"));
        assert!(nonempty(" \n", "ticket").is_err());
    }
}
