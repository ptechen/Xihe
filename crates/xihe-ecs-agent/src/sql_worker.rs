//! ECS error mapping for the shared SQLite operation queue.
use crate::ecs_schedule::SystemError;

pub(crate) type DatabaseWorker = xihe_sqlite::DatabaseWorker<SystemError>;

impl xihe_sqlite::WorkerError for SystemError {
    fn worker_error(label: &'static str, message: String) -> Self {
        Self::new(label, message)
    }
}
