//! What an uninstall does with an app's Postgres databases.
//!
//! Holding a database is not available yet, so an uninstall leaves each
//! database on its cluster under its recorded names, still recorded as the
//! Postgres database's, and a reinstall carries on with it. The one place an
//! uninstall deals with its databases is [`on_uninstall`].

use seedling_protocol::names::AppName;

use crate::runtime::db::Db;

/// Deal with `app`'s Postgres databases as its teardown completes. An error
/// holds the teardown back, to be tried again.
// spec: PGDA#held-databases
pub fn on_uninstall(_db: &Db, _app: &AppName) -> Result<(), String> {
    Ok(())
}
