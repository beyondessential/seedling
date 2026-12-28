#[path = "../core/src/runtime/db/migrate/build.rs"]
mod migrations;

fn main() {
    migrations::collect("src/store/migrations", "migrations.rs");
    migrations::collect("src/connections/migrations", "connections_migrations.rs");
}
