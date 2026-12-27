//! Video projects have a separate lifetime from chats, agents and model endpoints.
mod store;

pub use store::{Catalog, Projects};
