//! The process that keeps a host's place in a mesh.
//!
//! It runs apart from the daemon, so that upgrading the daemon leaves its
//! connections open. The daemon directs it over a Unix socket.

use seedling_protocol::error::{ErrorCode, OiError};

pub mod files;
pub mod forms;
pub mod libraries;
pub mod networks;
pub mod port;
pub mod probe;
pub mod process;
pub mod store;

pub(crate) fn invalid(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::RequirementsInvalid, message)
}
