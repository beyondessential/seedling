//! CloudNativePG's published image catalog: where it is, and how its document
//! becomes catalog entries.

use std::collections::{BTreeMap, BTreeSet};

use saphyr::{LoadableYamlNode, Yaml};

use super::{Entry, Key};

/// CloudNativePG's catalog of minimal PostgreSQL images with their extension
/// images, for Debian trixie, the release its current images are built on.
// spec: PGCL#fetching-the-catalog
pub const URL: &str = "https://raw.githubusercontent.com/cloudnative-pg/artifacts/main/image-catalogs-extensions/catalog-minimal-trixie.yaml";

/// The catalog is a few kilobytes; anything near this is not it.
pub const SIZE_LIMIT: usize = 1024 * 1024;

fn field<'a>(node: &'a Yaml<'a>, key: &str, at: &str) -> Result<&'a Yaml<'a>, String> {
    node.as_mapping_get(key)
        .ok_or_else(|| format!("{at} has no `{key}`"))
}

fn string(node: &Yaml<'_>, at: &str) -> Result<String, String> {
    node.as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{at} is not a string"))
}

fn sequence<'a>(node: &'a Yaml<'a>, at: &str) -> Result<&'a [Yaml<'a>], String> {
    node.as_sequence()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{at} is not a list"))
}

/// The entries `document` lists, or why it is not a catalog the runtime takes.
///
/// A document that lists no image, or lists one major twice, is refused as a
/// whole rather than stored: taking it would empty or muddle the host catalog
/// on the word of a broken publication.
// spec: PGCL#fetching-the-catalog
pub fn parse(document: &str) -> Result<Vec<Entry>, String> {
    let docs = Yaml::load_from_str(document).map_err(|e| format!("not YAML: {e}"))?;
    let [doc] = docs.as_slice() else {
        return Err(format!("expected one YAML document, found {}", docs.len()));
    };
    let kind = string(field(doc, "kind", "the catalog")?, "the catalog's kind")?;
    if kind != "ClusterImageCatalog" {
        return Err(format!("expected a ClusterImageCatalog, found a {kind}"));
    }
    let images = sequence(
        field(
            field(doc, "spec", "the catalog")?,
            "images",
            "the catalog's spec",
        )?,
        "the catalog's images",
    )?;
    if images.is_empty() {
        return Err("the catalog lists no image".to_owned());
    }

    let mut majors = BTreeSet::new();
    let mut entries = Vec::new();
    for (i, item) in images.iter().enumerate() {
        let at = format!("image {}", i + 1);
        let major = field(item, "major", &at)?
            .as_integer()
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| *m > 0)
            .ok_or_else(|| format!("{at}'s major is not a positive integer"))?;
        if !majors.insert(major) {
            return Err(format!("major version {major} is listed twice"));
        }
        let at = format!("major version {major}");
        entries.push(Entry {
            key: Key::base(major),
            image: string(field(item, "image", &at)?, &format!("{at}'s image"))?,
            library_dirs: Vec::new(),
            env: BTreeMap::new(),
        });

        let Some(extensions) = item.as_mapping_get("extensions") else {
            continue;
        };
        let mut names = BTreeSet::new();
        for (j, ext) in sequence(extensions, &format!("{at}'s extensions"))?
            .iter()
            .enumerate()
        {
            let at = format!("{at}'s extension {}", j + 1);
            let name = string(field(ext, "name", &at)?, &format!("{at}'s name"))?;
            let at = format!("extension {name} of major version {major}");
            if !names.insert(name.clone()) {
                return Err(format!("{at} is listed twice"));
            }
            let image = string(
                field(field(ext, "image", &at)?, "reference", &at)?,
                &format!("{at}'s image reference"),
            )?;
            let library_dirs = match ext.as_mapping_get("ld_library_path") {
                None => Vec::new(),
                Some(dirs) => sequence(dirs, &format!("{at}'s ld_library_path"))?
                    .iter()
                    .map(|d| string(d, &format!("{at}'s library directory")))
                    .collect::<Result<_, _>>()?,
            };
            let mut env = BTreeMap::new();
            if let Some(vars) = ext.as_mapping_get("env") {
                for var in sequence(vars, &format!("{at}'s env"))? {
                    let name = string(field(var, "name", &at)?, &format!("{at}'s variable"))?;
                    let value = string(
                        field(var, "value", &at)?,
                        &format!("{at}'s variable {name}"),
                    )?;
                    if env.insert(name.clone(), value).is_some() {
                        return Err(format!("{at} sets {name} twice"));
                    }
                }
            }
            entries.push(Entry {
                key: Key::extension(major, name),
                image,
                library_dirs,
                env,
            });
        }
    }

    for entry in &entries {
        entry.check().map_err(|e| {
            let what = match &entry.key.name {
                Some(name) => format!("extension {name} of major version {}", entry.key.major),
                None => format!("the base image of major version {}", entry.key.major),
            };
            format!("{what}: {e}")
        })?;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
