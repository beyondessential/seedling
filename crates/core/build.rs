//! Collects the database migrations, so that adding one edits no list.

use std::{env, fmt::Write as _, fs, path::Path};

#[path = "src/runtime/db/migrate/files.rs"]
mod files;

const MIGRATIONS: &str = "src/runtime/db/migrations";

fn main() {
    println!("cargo:rerun-if-changed={MIGRATIONS}");

    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join(MIGRATIONS);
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
