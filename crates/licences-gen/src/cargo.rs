//! The crates compiled into Seedling's programs.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use saphyr::{LoadableYamlNode, Yaml};
use serde::Deserialize;

use crate::Found;

/// The workflow whose build matrix says what a release is made of.
const RELEASE_WORKFLOW: &str = ".github/workflows/release.yml";

/// Programs the release builds, and the targets it builds them for.
type Built = (Vec<String>, Vec<String>);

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
    let workflow = root.join(RELEASE_WORKFLOW);
    let matrix = fs::read_to_string(&workflow)
        .map_err(|e| format!("reading {}: {e}", workflow.display()))?;
    let mut found = HashMap::new();
    for (programs, targets) in released(&matrix)? {
        let programs: Vec<&str> = programs.iter().map(String::as_str).collect();
        let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
        for package in compiled_into(&programs, metadata(root, &targets)?)? {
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

/// What a release is built of, from the build matrix of the release workflow:
/// the programs built, each with the targets they are built for, programs
/// built for the same targets together so that each set is resolved once.
///
/// Read from the workflow rather than written out again here, where a target
/// or a program added to the release would be missed and the packages it
/// carries left out of the listing with every check still passing.
fn released(workflow: &str) -> Result<Vec<Built>, String> {
    let at = |what: &str| format!("{RELEASE_WORKFLOW} {what}");
    let docs =
        Yaml::load_from_str(workflow).map_err(|e| at(&format!("is not YAML: {e}")).to_owned())?;
    let [doc] = docs.as_slice() else {
        return Err(at("is not one YAML document"));
    };
    let include = ["jobs", "build", "strategy", "matrix", "include"]
        .iter()
        .try_fold(doc, |node, key| {
            node.as_mapping_get(key)
                .ok_or_else(|| at(&format!("has no `{key}` where the build matrix belongs")))
        })?
        .as_sequence()
        .ok_or_else(|| at("gives a build matrix that is not a list"))?;

    let mut by_programs: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    for entry in include {
        let target = entry
            .as_mapping_get("target")
            .and_then(Yaml::as_str)
            .ok_or_else(|| at("builds an entry with no target named"))?;
        // Written for the shell that loops over them, so one string of names.
        let programs = entry
            .as_mapping_get("bins")
            .and_then(Yaml::as_str)
            .ok_or_else(|| at(&format!("builds {target} with no programs named")))?;
        let programs: Vec<String> = programs.split_whitespace().map(str::to_owned).collect();
        if programs.is_empty() {
            return Err(at(&format!("builds {target} with no programs named")));
        }
        by_programs
            .entry(programs)
            .or_default()
            .push(target.to_owned());
    }
    if by_programs.is_empty() {
        return Err(at("names no build targets"));
    }
    Ok(by_programs.into_iter().collect())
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
