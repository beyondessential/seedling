//! The mesh protocol: hidden, encrypted connections between nodes that trust
//! one another.
//!
//! It knows nothing of the program around it, which gives it a socket, an
//! identity key, somewhere to keep its state and the answer to who is trusted.

pub mod address;
mod book;
mod cbor;
mod certificate;
mod handshake;
pub mod id;
pub mod key;
pub mod node;
pub mod secret;
pub mod state;
pub mod statement;
pub mod ticket;
pub mod trust;

#[cfg(fuzzing)]
pub mod fuzzing;
#[cfg(test)]
mod testing;
mod transport;

pub use noq::AsyncUdpSocket;
