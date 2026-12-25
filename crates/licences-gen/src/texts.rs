//! A package's licence, and the texts that come with it.

use std::{ffi::OsStr, fs, io, path::Path};

use spdx::{Expression, ParseMode};

/// What the name of a file holding a licence begins with.
const LICENCES: [&str; 3] = ["licen", "copying", "unlicen"];

/// What the name of a file holding a notice, which goes with a licence rather
/// than being one, begins with.
const NOTICES: [&str; 3] = ["copyright", "notice", "patents"];

/// Extensions of files that are about licences without holding one.
const NOT_TEXT: [&str; 12] = [
    "rs", "toml", "json", "js", "mjs", "cjs", "ts", "mts", "cts", "py", "sh", "hbs",
];

/// The licence expression a package declares, and its texts: those in its
/// directory, and, where none of them is a licence, the standard ones of the
/// licences the expression names.
// spec: LIC#package-contents
pub fn of(declared: Option<&str>, dir: &Path) -> Result<(String, Vec<String>), String> {
    let declared = declared.ok_or("declares no licence")?;
    // Registries hold expressions from before they were checked, such as
    // `MIT/Apache-2.0`.
    let licence = Expression::canonicalize(declared)
        .map_err(|e| format!("declares a licence that cannot be read: {e}"))?
        .unwrap_or_else(|| declared.to_owned());
    let expression = Expression::parse_mode(&licence, ParseMode::LAX)
        .map_err(|e| format!("declares a licence that cannot be read: {e}"))?;

    let mut texts =
        carried(dir).map_err(|e| format!("reading its licence files in {}: {e}", dir.display()))?;
    if !texts.has_licence {
        texts.texts.extend(standard(&expression)?);
    }
    Ok((licence, texts.texts))
}

struct Carried {
    texts: Vec<String>,
    /// Whether any of the texts is a licence, as against a notice.
    has_licence: bool,
}

/// The licence and notice texts in a package's directory, in the order of
/// their files' names.
fn carried(dir: &Path) -> io::Result<Carried> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name() else {
            continue;
        };
        let is_licence = begins_with(name, &LICENCES);
        if !is_licence && !begins_with(name, &NOTICES) {
            continue;
        }
        if path.is_file() {
            files.push((path, is_licence));
        } else if path.is_dir() {
            for entry in fs::read_dir(&path)? {
                let path = entry?.path();
                if path.is_file() {
                    files.push((path, is_licence));
                }
            }
        }
    }
    files.retain(|(f, _)| {
        !f.extension()
            .is_some_and(|e| NOT_TEXT.iter().any(|n| e.eq_ignore_ascii_case(n)))
    });
    files.sort();

    let mut carried = Carried {
        texts: Vec::new(),
        has_licence: false,
    };
    for (file, is_licence) in files {
        let text = String::from_utf8_lossy(&fs::read(file)?).replace("\r\n", "\n");
        if !text.trim().is_empty() {
            carried.texts.push(text);
            carried.has_licence |= is_licence;
        }
    }
    Ok(carried)
}

fn begins_with(name: &OsStr, any: &[&str]) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    any.iter().any(|n| name.starts_with(n))
}

/// The standard text of each licence and exception an expression names.
fn standard(expression: &Expression) -> Result<Vec<String>, String> {
    let mut texts = Vec::new();
    for requirement in expression.requirements() {
        let licence = requirement.req.license.id().ok_or_else(|| {
            format!(
                "carries no licence text, and {} has no standard one",
                requirement.req
            )
        })?;
        texts.push(licence.text().to_owned());
        if let Some(addition) = &requirement.req.addition {
            let exception = addition.id().ok_or_else(|| {
                format!(
                    "carries no licence text, and {} has no standard one",
                    requirement.req
                )
            })?;
            texts.push(exception.text().to_owned());
        }
    }
    Ok(texts)
}

#[cfg(test)]
mod tests;
