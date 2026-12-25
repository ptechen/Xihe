//! Xihe peer identities, QR bootstrap, routing and durable packet delivery.
//! Disable default features for the wire and UI types alone (including WebAssembly).
#![forbid(unsafe_code)]

pub mod address;
pub mod device;
pub mod endpoints;

#[cfg(feature = "runtime")]
mod runtime;
#[cfg(feature = "runtime")]
pub use runtime::{Node, PairDevices, Result, ledger, network};
