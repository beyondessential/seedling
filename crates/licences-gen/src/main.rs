//! Writes the package listing a Seedling release carries, from the lockfiles
//! and the packages they name as downloaded: `crates/licences/build.rs` embeds
//! it. Needs `npm ci` to have run in the frontend.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use seedling_licences::{Listing, Package, lockfiles};

mod cargo;
mod npm;
mod texts;

/// A package as its registry has it.
#[derive(Debug)]
struct Found {
    name: String,
    version: String,
    /// What it declares, not yet read as an expression.
    licence: Option<String>,
    address: String,
    dir: PathBuf,
}

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    match generate(&root) {
        Ok(listing) => {
            println!(
                "{} packages, {} distinct licence texts",
                listing.packages.len(),
                listing.texts.len()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn generate(root: &Path) -> Result<Listing, String> {
    let lockfiles = || lockfiles::read(root).map_err(|e| format!("reading the lockfiles: {e}"));
    // Read before the packages are, so that the stamp vouches for what the
    // listing was made from rather than for a change made while it was being
    // made, which the build would then take the listing as covering.
    let of = lockfiles()?;

    let mut found = cargo::packages(root)?;
    found.extend(npm::packages(root)?);
    let listing = list(found)?;
    if lockfiles()? != of {
        return Err(
            "the lockfiles changed while the listing was being made; run it again".to_owned(),
        );
    }

    let dir = root.join("crates/licences/generated");
    let write = |name: &str, contents: &[u8]| {
        fs::write(dir.join(name), contents).map_err(|e| format!("writing {name}: {e}"))
    };
    fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    // The lockfiles go last and are emptied first, so that a listing they
    // vouch for is a whole one.
    write("lockfiles", b"")?;
    write(
        "listing.json",
        &serde_json::to_vec(&listing).map_err(|e| e.to_string())?,
    )?;
    write("lockfiles", of.as_bytes())?;
    Ok(listing)
}

/// A version in the parts it is ordered by: each dot-separated part as far as
/// it is a number, then what follows it. Compared as strings, 0.10.1 would
/// come before 0.9.5.
fn version_key(version: &str) -> Vec<(u64, String)> {
    version
        .split('.')
        .map(|part| {
            let number = part.len() - part.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            (
                part[..number].parse().unwrap_or(0),
                part[number..].to_owned(),
            )
        })
        .collect()
}

/// The listing of `found`, or every package that cannot be listed and why.
// spec: LIC#package-contents
fn list(mut found: Vec<Found>) -> Result<Listing, String> {
    found.sort_by_cached_key(|p| {
        (
            p.name.trim_start_matches('@').to_lowercase(),
            version_key(&p.version),
        )
    });

    let mut packages = Vec::new();
    let mut distinct = Vec::new();
    let mut positions = HashMap::new();
    let mut problems = Vec::new();
    for package in found {
        let (licence, texts) = match texts::of(package.licence.as_deref(), &package.dir) {
            Ok(known) => known,
            Err(e) => {
                problems.push(format!("{} {}: {e}", package.name, package.version));
                continue;
            }
        };
        let mut refs = Vec::new();
        for text in texts {
            // Copies of one text differ in how they are wrapped and indented.
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let position = *positions.entry(words).or_insert_with(|| {
                distinct.push(text);
                distinct.len() - 1
            });
            if !refs.contains(&position) {
                refs.push(position);
            }
        }
        packages.push(Package {
            name: package.name,
            version: package.version,
            licence,
            address: package.address,
            texts: refs,
        });
    }
    if !problems.is_empty() {
        return Err(format!(
            "these packages cannot be listed:\n{}",
            problems.join("\n")
        ));
    }
    Ok(Listing {
        packages,
        texts: distinct,
    })
}

#[cfg(test)]
mod tests;
