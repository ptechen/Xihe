//! SQLite persistence shared by Xihe's native runtimes.
//! SQL, connection settings and migrations are private to this crate.
mod connection;
mod error;
mod worker;
pub use connection::{Bind, Column, Record, Store, Transaction, Values};
pub use error::{Error, OptionalExtension, Result};
pub use worker::{DatabaseWorker, WorkerError};
pub mod library;
mod migration;
#[macro_use]
mod repository;
mod checkpoint;
pub use checkpoint::CheckpointStore;
mod cluster;
pub use cluster::ClusterStore;
mod desk;
pub use desk::DeskStore;
mod devices;
pub use devices::DeviceItem;
pub use devices::DevicesStore;
mod dispatch;
pub use dispatch::DispatchStore;
mod host;
pub use host::HostStore;
mod maintenance;
pub use maintenance::MaintenanceStore;
mod operations;
pub use operations::OperationsStore;
mod recall;
pub use recall::RecallStore;
mod workbench;
pub use workbench::WorkbenchStore;
#[cfg(feature = "test-support")]
mod fixtures;
