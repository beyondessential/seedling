//! The mesh protocol: hidden, encrypted connections between nodes that trust
//! one another.
//!
//! It knows nothing of the program around it, which gives it a socket, an
//! identity key and somewhere to keep its state.
//!
//! A [node](node::Node) can have a UDP port to itself, or share a
//! [port](port::Port) with nodes of other meshes.

pub mod address;
mod beacon;
mod book;
mod cbor;
mod certificate;
mod fields;
mod handshake;
pub mod id;
pub mod key;
pub mod node;
pub mod port;
mod relaying;
pub mod secret;
pub mod service;
pub mod state;
pub mod statement;
pub mod ticket;
pub mod trust;

#[cfg(fuzzing)]
pub mod fuzzing;
#[cfg(test)]
mod testing;
mod transport;

pub use noq::{AsyncUdpSocket, udp::EcnCodepoint};
