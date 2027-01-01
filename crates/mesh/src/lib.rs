//! The process that keeps a host's place in a mesh.
//!
//! It runs apart from the daemon, so that upgrading the daemon leaves its
//! connections open. The daemon directs it over a Unix socket.

pub mod connections;
pub mod files;
mod forms;
mod libraries;
pub mod link;
mod listing;
pub mod networks;
pub mod port;
mod probe;
pub mod process;
mod relaying;
mod store;
mod targets;
