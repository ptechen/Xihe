//! Headless Xihe studio. Each instance holds the exclusive lock on one workspace.
//! Open the workspace, then call [Workspace::background] once from a Tokio runtime.
//!
//! ```no_run
//! use std::{path::PathBuf, sync::Arc};
//! use xihe_protocol::Request;
//! use xihe_studio::Workspace;
//!
//! async fn start(root: PathBuf) -> Result<Arc<Workspace>, String> {
//!     let studio = Arc::new(Workspace::open(root)?);
//!     studio.background();
//!     let snapshot = studio.dispatch(Request::Load).await?;
//!     // Send the snapshot to the client and retain the workspace for later requests.
//!     Ok(studio)
//! }
//! ```
//!
//! Hosts running task boards must route the `--xihe-worker` command line to
//! `xihe_ecs_agent::agent_tasks::run_task_worker` in their own executable.

mod evolution;
mod learning;
mod runtime;
mod workspace;
pub use workspace::{Vault, Workspace, maintenance::maintain};
use xihe_extensions as extensions;
use xihe_protocol as shared;

type Result<T> = std::result::Result<T, String>;

#[cfg(test)]
mod tests;
