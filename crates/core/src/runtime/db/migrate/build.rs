//! Collects a crate's database migrations, so that adding one edits no list.
//!
//! The build script of each crate that has migrations includes this file.

use std::{env, fmt::Write as _, fs, path::Path};

mod files;

/// Write `migrations.rs` for the crate being built, which defines `MIGRATIONS`
/// from the files in its directory `migrations`.
pub fn collect(migrations: &str) {
    println!("cargo:rerun-if-changed={migrations}");

    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join(migrations);
    let names = fs::read_dir(&dir).unwrap().map(|entry| {
        let name = entry.unwrap().file_name();
        name.into_string().expect("migrations have UTF-8 names")
    });
    let migrations = files::collect(names).unwrap_or_else(|e| panic!("in {}: {e}", dir.display()));

    let mut modules = String::new();
    let mut entries = String::new();
    for (i, files::Files { name, rust }) in migrations.iter().enumerate() {
        let sql = dir.join(format!("{name}.sql"));
        let run = if *rust {
            let path = dir.join(format!("{name}.rs"));
            writeln!(modules, "#[path = {path:?}]\nmod migration_{i};").unwrap();
            format!("Some(migration_{i}::run)")
        } else {
            "None".to_owned()
        };
        writeln!(
            entries,
            "Migration {{ name: {name:?}, sql: include_str!({sql:?}), run: {run} }},"
        )
        .unwrap();
    }
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("migrations.rs"),
        format!("{modules}const MIGRATIONS: &[Migration] = &[\n{entries}];\n"),
    )
    .unwrap();
}
