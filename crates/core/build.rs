#[path = "src/runtime/db/migrate/build.rs"]
mod migrations;

fn main() {
    migrations::collect("src/runtime/db/migrations", "migrations.rs");
}
