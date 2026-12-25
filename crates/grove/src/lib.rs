//! The mesh protocol: hidden, encrypted connections between nodes that trust
//! one another.
//!
//! It knows nothing of the program around it, which gives it a socket, an
//! identity key, somewhere to keep its state and the answer to who is trusted.

mod cbor;
pub mod id;
pub mod key;
pub mod secret;
pub mod statement;

#[cfg(test)]
mod testing;
mod transport;
