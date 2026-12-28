//! The migrations of the connection log, applied by the rules for the
//! runtime's.

use rusqlite::Connection;
use seedling_core::runtime::db::migrate::{
    MigrateError, Migration, ON_UNKNOWN, begin_record, bring_up_to_date,
};

#[cfg(test)]
#[expect(
    clippy::duplicate_mod,
    reason = "each list of migrations is checked by a copy of its own"
)]
#[path = "../../../core/src/runtime/db/migrate/order.rs"]
mod order;

// `MIGRATIONS`, in the order they are applied.
include!(concat!(env!("OUT_DIR"), "/connections_migrations.rs"));

// spec: MPRC#connection-log-storage
pub(super) fn migrate(connection: &Connection) -> Result<(), MigrateError> {
    bring_up_to_date(connection, MIGRATIONS, ON_UNKNOWN, begin_record)
}
