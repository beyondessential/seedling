//! Seedling's licence, and the third-party packages a build carries with
//! theirs.

use std::{
    io::{self, Write},
    sync::OnceLock,
};

use serde::{Deserialize, Serialize};

pub mod lockfiles;

/// Where Seedling's source is published.
// spec: LIC#seedlings-licence
pub const SOURCE: &str = "https://github.com/beyondessential/seedling";

/// BES International, who make Seedling.
pub const PUBLISHER: &str = "https://www.bes.au";

// spec: LIC#licence-notice
// spec: LIC#seedlings-licence
pub const NOTICE: &str = "\
Copyright © 2026 BES International

Seedling is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.

Seedling is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.";

/// The full text of Seedling's licence.
pub const LICENCE: &str = include_str!("../../../LICENSE");

/// What a program says where it would show the listing and has none.
// spec: LIC#package-contents
pub const NO_LISTING: &str = "This build carries no package listing.";

/// Every third-party package in a release, in name order.
// spec: LIC#package-listing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub packages: Vec<Package>,
    /// The distinct licence texts, which packages refer to by position: many
    /// carry the same one.
    pub texts: Vec<String>,
}

// spec: LIC#package-contents
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// An SPDX licence expression.
    pub licence: String,
    pub address: String,
    pub texts: Vec<usize>,
}

/// Software that is not in a release, and that the runtime runs in containers
/// of its own.
// spec: LIC#infrastructure-software-credits
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Infrastructure {
    pub name: &'static str,
    /// `None` where the host decides it.
    pub version: Option<&'static str>,
    /// An SPDX licence expression.
    pub licence: &'static str,
    pub address: &'static str,
}

/// The versions are those of the images the runtime pins, which a test in
/// `seedling-core` holds them to.
// spec: LIC#infrastructure-software-credits
pub const INFRASTRUCTURE: [Infrastructure; 6] = [
    Infrastructure {
        name: "Caddy",
        version: Some("2.11.9"),
        licence: "Apache-2.0",
        address: "https://github.com/caddyserver/caddy",
    },
    Infrastructure {
        name: "caddy-l4",
        version: Some("0.1.3"),
        licence: "Apache-2.0",
        address: "https://github.com/mholt/caddy-l4",
    },
    Infrastructure {
        name: "caddy-ratelimit",
        version: Some("5625512"),
        licence: "Apache-2.0",
        address: "https://github.com/mholt/caddy-ratelimit",
    },
    Infrastructure {
        name: "CoreDNS",
        version: Some("1.12.1"),
        licence: "Apache-2.0",
        address: "https://github.com/coredns/coredns",
    },
    Infrastructure {
        name: "PostgreSQL",
        version: None,
        licence: "PostgreSQL",
        address: "https://github.com/postgres/postgres",
    },
    Infrastructure {
        name: "Tayga",
        version: Some("0.9.6"),
        licence: "GPL-2.0-or-later",
        address: "https://github.com/apalrd/tayga",
    },
];

/// The version of the infrastructure software credited as `name`, where the
/// credits give one.
pub fn infrastructure_version(name: &str) -> Option<&'static str> {
    INFRASTRUCTURE
        .iter()
        .find(|i| i.name == name)
        .and_then(|i| i.version)
}

impl Infrastructure {
    /// The version as it is shown.
    pub fn shown_version(&self) -> &'static str {
        self.version.unwrap_or("varies")
    }
}

/// The listing this build carries, or `None` in a development build made
/// without one. An optimised build always has one.
// spec: LIC#package-contents
pub fn listing() -> Option<&'static Listing> {
    static LISTING: OnceLock<Option<Listing>> = OnceLock::new();
    LISTING
        .get_or_init(|| {
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/listing.json")))
                .expect("the embedded package listing is as seedling-licences-gen wrote it")
        })
        .as_ref()
}

impl Listing {
    /// Write a package's whole entry.
    pub fn write_entry(&self, package: &Package, out: &mut impl Write) -> io::Result<()> {
        write_heading(package, out)?;
        for &text in &package.texts {
            writeln!(out, "\n{}", self.texts[text].trim_end())?;
        }
        Ok(())
    }
}

fn write_heading(package: &Package, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "{} {}", package.name, package.version)?;
    writeln!(out, "{}", package.licence)?;
    writeln!(out, "{}", package.address)
}

/// Write the licence notice, the source's address, the infrastructure software
/// and every entry of `listing`, each distinct text once with the packages it belongs to pointing
/// at it by number.
// spec: LIC#package-contents
pub fn write_all(listing: Option<&Listing>, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "{NOTICE}\n\nSource: {SOURCE}\n")?;
    // spec: LIC#infrastructure-software-credits
    writeln!(
        out,
        "Seedling runs this software in containers of its own. It is not included in Seedling."
    )?;
    for software in &INFRASTRUCTURE {
        writeln!(out, "\n{} {}", software.name, software.shown_version())?;
        writeln!(out, "{}\n{}", software.licence, software.address)?;
    }
    writeln!(out)?;
    let Some(listing) = listing else {
        return writeln!(out, "{NO_LISTING}");
    };
    writeln!(out, "Seedling includes these third-party packages.")?;
    for package in &listing.packages {
        writeln!(out)?;
        write_heading(package, out)?;
        let texts: Vec<String> = package.texts.iter().map(|t| (t + 1).to_string()).collect();
        writeln!(out, "Licence texts: {}", texts.join(", "))?;
    }
    for (index, text) in listing.texts.iter().enumerate() {
        writeln!(out, "\n---- Licence text {} ----\n", index + 1)?;
        writeln!(out, "{}", text.trim_end())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
