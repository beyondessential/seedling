//! The migrations of the mesh state, applied by the rules for the runtime's.
//!
//! They run before anything is known of the state key, so one can change
//! tables and cannot read what is encrypted in them.

use rusqlite::Connection;
use seedling_core::runtime::db::migrate::{
    MigrateError, Migration, ON_UNKNOWN, begin_record, bring_up_to_date,
};

#[cfg(test)]
#[path = "../../../core/src/runtime/db/migrate/order.rs"]
mod order;

// `MIGRATIONS`, in the order they are applied.
include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

// spec: MPRC#mesh-state-migrations
pub(super) fn migrate(connection: &Connection) -> Result<(), MigrateError> {
    bring_up_to_date(connection, MIGRATIONS, ON_UNKNOWN, begin_record)
}

#[cfg(test)]
mod tests;
