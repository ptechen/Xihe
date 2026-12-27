#![doc = include_str!("../README.md")]
#![allow(
    missing_docs,
    reason = "Internal serde DTO fields follow the existing workspace wire format"
)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use xihe_p2p::device;
pub use xihe_video_protocol as video;

mod agent;
pub use agent::*;
mod conversation;
pub use conversation::*;
mod skill;
pub use skill::*;
mod view;
pub use view::*;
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
