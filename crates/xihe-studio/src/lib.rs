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
//! Hosts running task boards call [run_task_worker_if_requested] before starting Tokio.

use xihe_evolution as evolution;
mod learning;
mod runtime;
mod workspace;
pub use workspace::{Vault, Workspace, maintenance::maintain};
use xihe_extensions as extensions;
use xihe_protocol as shared;

type Result<T> = std::result::Result<T, String>;

/// Run a supervised task subprocess only for the dedicated worker flag.
/// Return its exit code to the OS instead of starting the host application.
/// Call this before initializing a Tokio runtime, as the worker supplies its own.
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     if let Some(code) = xihe_studio::run_task_worker_if_requested() {
///         return code;
///     }
///     // Start the normal host here.
///     std::process::ExitCode::SUCCESS
/// }
/// ```
pub fn run_task_worker_if_requested() -> Option<std::process::ExitCode> {
    use std::process::ExitCode;
    if std::env::args_os().nth(1)? != "--xihe-worker" {
        return None;
    }
    Some(match xihe_ecs_agent::agent_tasks::run_task_worker() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    })
}

#[cfg(test)]
mod tests;
