//! Serializable contracts shared by Xihe's WebAssembly UI and native hosts.
//! The same models are also used for legacy workspace import and export.
//! Keep wire names, serde defaults and omissions compatible with prior releases.
#![allow(
    missing_docs,
    reason = "Internal serde DTO fields follow the existing workspace wire format"
)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use xihe_p2p::device;

mod agent;
pub use agent::*;
mod conversation;
pub use conversation::*;
mod skill;
pub use skill::*;
mod workspace;
pub use workspace::*;
mod learning;
pub use learning::*;
mod request;
pub use request::*;
mod evolution;
pub use evolution::*;
mod connection;
pub use connection::*;
mod schedule;
pub use schedule::*;
mod board;
pub use board::*;

#[cfg(test)]
mod tests;
