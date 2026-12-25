//! The npm packages delivered to browsers as part of the console.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::Found;

const FRONTEND: &str = "crates/web/frontend";

#[derive(Deserialize)]
struct Lockfile {
    /// By where each is installed, with the frontend itself under `""`.
    packages: BTreeMap<String, Locked>,
}

#[derive(Deserialize)]
struct Locked {
    version: Option<String>,
    license: Option<String>,
    #[serde(default)]
    dev: bool,
    /// A package for one platform alone is optional, and the lockfile holds
    /// every platform's.
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
struct Installed {
    version: String,
}

// spec: LIC#package-contents
pub fn packages(root: &Path) -> Result<Vec<Found>, String> {
    in_frontend(&root.join(FRONTEND))
}

fn in_frontend(frontend: &Path) -> Result<Vec<Found>, String> {
    let lockfile: Lockfile = read(&frontend.join("package-lock.json"))?;
    // One package can be installed in several places.
    let mut found = BTreeMap::new();
    for (path, locked) in lockfile.packages {
        let Some((_, name)) = path.rsplit_once("node_modules/") else {
            continue;
        };
        if locked.dev {
            continue;
        }
        let version = locked
            .version
            .ok_or_else(|| format!("package-lock.json gives no version for {path}"))?;
        let dir = frontend.join(&path);
        // An optional package npm left out is not in the console either, and
        // a package for another platform is never installed on this one.
        if locked.optional && !dir.exists() {
            continue;
        }
        let installed: Installed = read(&dir.join("package.json"))
            .map_err(|e| format!("{e}\nrun `npm ci` in {FRONTEND} first"))?;
        if installed.version != version {
            return Err(format!(
                "{path} is installed at {}, not {version} as locked; run `npm ci` in {FRONTEND} first",
                installed.version
            ));
        }
        found.insert(
            (name.to_owned(), version.clone()),
            Found {
                name: name.to_owned(),
                address: format!("https://www.npmjs.com/package/{name}/v/{version}"),
                version,
                licence: locked.license,
                dir,
            },
        );
    }
    Ok(found.into_values().collect())
}

fn read<T: DeserializeOwned>(path: &PathBuf) -> Result<T, String> {
    let bytes = fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("reading {}: {e}", path.display()))
}

#[cfg(test)]
mod tests;
