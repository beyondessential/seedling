//! Which files make up the migrations, worked out by the build script.

/// A migration's files, by the name they share.
#[derive(Debug, PartialEq, Eq)]
pub struct Files {
    pub name: String,
    /// Whether there is a Rust file beside the SQL one.
    pub rust: bool,
}

/// The migrations among the files named `files`, in the order they apply.
pub fn collect(files: impl IntoIterator<Item = String>) -> Result<Vec<Files>, String> {
    let mut sql = Vec::new();
    let mut rust = Vec::new();
    for file in files {
        // Editors and file managers leave these.
        if file.starts_with('.') {
            continue;
        }
        let (name, of_kind) = match file.rsplit_once('.') {
            Some((name, "sql")) => (name, &mut sql),
            Some((name, "rs")) => (name, &mut rust),
            _ => return Err(misnamed(&file)),
        };
        if !is_name(name) {
            return Err(misnamed(&file));
        }
        of_kind.push(name.to_owned());
    }
    if let Some(name) = rust.iter().find(|name| !sql.contains(name)) {
        return Err(format!(
            "{name}.rs has no {name}.sql, which it would run after"
        ));
    }
    sql.sort();
    Ok(sql
        .into_iter()
        .map(|name| Files {
            rust: rust.contains(&name),
            name,
        })
        .collect())
}

fn is_name(name: &str) -> bool {
    let Some((timestamp, label)) = name.split_once('-') else {
        return false;
    };
    timestamp.len() == 14
        && timestamp.bytes().all(|b| b.is_ascii_digit())
        && !label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn misnamed(file: &str) -> String {
    format!(
        "{file} is not named as a migration, such as 20261227101500-mesh-settings.sql; \
         `just migration <name>` creates one, or `just mesh-migration <name>` for the mesh"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collected(files: &[&str]) -> Result<Vec<(String, bool)>, String> {
        let files = files.iter().map(|&f| f.to_owned());
        Ok(collect(files)?
            .into_iter()
            .map(|f| (f.name, f.rust))
            .collect())
    }

    #[test]
    fn migrations_are_ordered_by_name_with_their_rust() {
        assert_eq!(
            collected(&[
                "20270103160212-cert-owners.rs",
                "20270103160212-cert-owners.sql",
                ".20270103160212-cert-owners.sql.swp",
                "00000000000000-baseline.sql",
                "20261227101500-mesh-settings.sql",
            ]),
            Ok(vec![
                ("00000000000000-baseline".to_owned(), false),
                ("20261227101500-mesh-settings".to_owned(), false),
                ("20270103160212-cert-owners".to_owned(), true),
            ])
        );
    }

    #[test]
    fn a_misnamed_file_is_named_in_the_error() {
        for file in [
            "v103.sql",
            "20261227-mesh-settings.sql",
            "20261227101500.sql",
            "20261227101500-.sql",
            "20261227101500-Mesh.sql",
            "20261227101500-mesh-settings.txt",
            "README",
        ] {
            let error = collected(&[file]).expect_err(file);
            assert!(error.starts_with(file), "{error}");
        }
    }

    #[test]
    fn rust_without_sql_is_refused() {
        let error = collected(&["20270103160212-cert-owners.rs"]).unwrap_err();
        assert!(
            error.contains("no 20270103160212-cert-owners.sql"),
            "{error}"
        );
    }
}
