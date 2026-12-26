//! The process that keeps a host's place in a mesh.
//!
//! It runs apart from the daemon, so that upgrading the daemon leaves its
//! connections open. The daemon directs it over a Unix socket.

pub mod files;
pub mod forms;
pub mod libraries;
pub mod networks;
pub mod port;
pub mod probe;
pub mod process;
pub mod store;
