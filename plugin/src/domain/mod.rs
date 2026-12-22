//! Pure rules: no host, no I/O, no serialization.

pub mod network;
pub mod policy;

pub use network::{Network, NetworkError};
pub use policy::{Decision, MissingClient, Policy};
