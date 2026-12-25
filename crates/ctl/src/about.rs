//! What Seedling is and the licences it is distributed under, none of which
//! needs a server.

use std::io::{self, Write};

use clap::Subcommand;
use seedling_licences::{
    INFRASTRUCTURE, LICENCE, Listing, NO_LISTING, NOTICE, PUBLISHER, SOURCE, listing,
};

#[derive(Subcommand)]
pub(super) enum AboutCommand {
    /// Print the full text of Seedling's licence
    Licence,
    /// List the software Seedling runs in its own containers, with its licences
    Infrastructure,
    /// List the third-party packages in Seedling with their licences
    Packages,
    /// Print a third-party package's licence texts
    Package {
        /// The package's name, as `about packages` lists it
        name: String,
    },
}

// spec: CLI#about
pub(super) fn dispatch(command: Option<&AboutCommand>) {
    if let Err(e) = run(command, listing, &mut io::stdout().lock()) {
        // A pager that is closed early has seen what it wanted.
        if e.kind() == io::ErrorKind::BrokenPipe {
            return;
        }
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

// spec: CLI#about
// The listing is read only where it is shown, as parsing it costs more than
// the whole of a command that does not.
fn run<'a>(
    command: Option<&AboutCommand>,
    listing: impl FnOnce() -> Option<&'a Listing>,
    out: &mut impl Write,
) -> io::Result<()> {
    let listing = || listing().ok_or_else(|| io::Error::other(NO_LISTING));
    match command {
        None => {
            writeln!(out, "Seedling {}", env!("CARGO_PKG_VERSION"))?;
            writeln!(out, "Source: {SOURCE}")?;
            writeln!(out, "Made by Beyond Essential Systems: {PUBLISHER}")?;
            writeln!(out, "\n{NOTICE}")
        }
        Some(AboutCommand::Licence) => write!(out, "{LICENCE}"),
        Some(AboutCommand::Infrastructure) => infrastructure(out),
        Some(AboutCommand::Packages) => packages(listing()?, out),
        Some(AboutCommand::Package { name }) => package(listing()?, name, out),
    }
}

// spec: LIC#infrastructure-software-credits
fn infrastructure(out: &mut impl Write) -> io::Result<()> {
    let width = |of: fn(&seedling_licences::Infrastructure) -> &'static str| {
        INFRASTRUCTURE
            .iter()
            .map(|i| of(i).len())
            .max()
            .unwrap_or(0)
    };
    let (name, version, licence) = (
        width(|i| i.name),
        width(|i| i.shown_version()),
        width(|i| i.licence),
    );
    for i in &INFRASTRUCTURE {
        writeln!(
            out,
            "{:name$}  {:version$}  {:licence$}  {}",
            i.name,
            i.shown_version(),
            i.licence,
            i.address
        )?;
    }
    Ok(())
}

fn packages(listing: &Listing, out: &mut impl Write) -> io::Result<()> {
    let width = |of: fn(&seedling_licences::Package) -> &str| {
        listing
            .packages
            .iter()
            .map(|p| of(p).len())
            .max()
            .unwrap_or(0)
    };
    let (name, version) = (width(|p| &p.name), width(|p| &p.version));
    for p in &listing.packages {
        writeln!(
            out,
            "{:name$}  {:version$}  {}",
            p.name, p.version, p.licence
        )?;
    }
    Ok(())
}

fn package(listing: &Listing, name: &str, out: &mut impl Write) -> io::Result<()> {
    let mut found = listing.packages.iter().filter(|p| p.name == name);
    let first = found
        .next()
        .ok_or_else(|| io::Error::other(format!("Seedling includes no package named {name}")))?;
    listing.write_entry(first, out)?;
    for other in found {
        writeln!(out)?;
        listing.write_entry(other, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
