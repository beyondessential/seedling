//! The crates compiled into Seedling's programs.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

use crate::Found;

/// The programs a release has, and the platforms it has each for: the targets
/// `.github/workflows/release.yml` builds.
const RELEASED: [(&[&str], &[&str]); 2] = [
    (
        &["seedling"],
        &["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"],
    ),
    (
        &["seedling-ctl", "seedling-web"],
        &[
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ],
    ),
];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    repository: Option<String>,
    /// Where it came from, or `None` for a crate of the workspace.
    source: Option<String>,
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dep>,
}

#[derive(Deserialize)]
struct Dep {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    /// `None` for a normal dependency, as against one for tests or builds.
    kind: Option<String>,
}

// spec: LIC#package-contents
pub fn packages(root: &Path) -> Result<Vec<Found>, String> {
    let mut found = HashMap::new();
    for (programs, targets) in RELEASED {
        for package in compiled_into(programs, metadata(root, targets)?)? {
            found.insert(package.id.clone(), package);
        }
    }
    Ok(found
        .into_values()
        .map(|p| Found {
            address: address(&p),
            dir: p.manifest_path.parent().unwrap_or(root).to_owned(),
            name: p.name,
            version: p.version,
            licence: p.license,
        })
        .collect())
}

/// The dependencies resolved for `targets`, whose crates this downloads.
fn metadata(root: &Path, targets: &[&str]) -> Result<Metadata, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version=1", "--locked"])
        .args(targets.iter().map(|t| format!("--filter-platform={t}")))
        .current_dir(root)
        .output()
        .map_err(|e| format!("running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("reading cargo metadata: {e}"))
}

/// The crates from outside the workspace that `programs` depend on, other
/// than to be built or tested.
fn compiled_into(programs: &[&str], metadata: Metadata) -> Result<Vec<Package>, String> {
    let nodes: HashMap<&str, &Node> = metadata
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();

    let mut pending = Vec::new();
    for program in programs {
        let package = metadata
            .packages
            .iter()
            .find(|p| p.source.is_none() && p.name == *program)
            .ok_or_else(|| format!("the workspace has no crate {program}"))?;
        pending.push(package.id.as_str());
    }

    let mut reached = HashSet::new();
    while let Some(id) = pending.pop() {
        if !reached.insert(id.to_owned()) {
            continue;
        }
        let node = nodes
            .get(id)
            .ok_or_else(|| format!("cargo metadata does not resolve {id}"))?;
        pending.extend(
            node.deps
                .iter()
                .filter(|d| d.dep_kinds.iter().any(|k| k.kind.is_none()))
                .map(|d| d.pkg.as_str()),
        );
    }

    Ok(metadata
        .packages
        .into_iter()
        .filter(|p| p.source.is_some() && reached.contains(&p.id))
        .collect())
}

/// The crate's repository where it gives one that can be followed, otherwise
/// its page on the registry.
fn address(package: &Package) -> String {
    package
        .repository
        .as_deref()
        .filter(|r| r.starts_with("https://") || r.starts_with("http://"))
        .map_or_else(
            || {
                format!(
                    "https://crates.io/crates/{}/{}",
                    package.name, package.version
                )
            },
            |r| r.strip_suffix(".git").unwrap_or(r).to_owned(),
        )
}

#[cfg(test)]
mod tests;
