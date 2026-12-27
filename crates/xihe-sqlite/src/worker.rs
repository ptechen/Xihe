//! Ordered execution for async callers with synchronous domain validation.
use crate::Store;
use std::sync::{Arc, mpsc};
use tokio::sync::oneshot;

type Operation = Box<dyn FnOnce(&mut Store) + Send>;

/// Map queue failures into the caller's domain error.
pub trait WorkerError: Send + 'static {
    /// Construct a storage worker error.
    fn worker_error(label: &'static str, message: String) -> Self;
}

struct Queue {
    tx: Option<mpsc::SyncSender<Operation>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take()
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

/// A bounded FIFO for operations that must be accepted before releasing a lock.
pub struct DatabaseWorker<E>(
    Arc<Queue>,
    &'static str,
    std::marker::PhantomData<fn() -> E>,
);

impl<E> Clone for DatabaseWorker<E> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), self.1, std::marker::PhantomData)
    }
}

impl<E: WorkerError> DatabaseWorker<E> {
    /// Transfer ownership of one store to an ordered queue.
    pub fn start(mut store: Store, label: &'static str) -> Result<Self, E> {
        let (tx, rx) = mpsc::sync_channel::<Operation>(1024);
        let thread = std::thread::Builder::new()
            .name(format!("xihe-{label}"))
            .spawn(move || {
                for run in rx {
                    run(&mut store);
                }
            })
            .map_err(|e| E::worker_error(label, e.to_string()))?;
        Ok(Self(
            Arc::new(Queue {
                tx: Some(tx),
                thread: Some(thread),
            }),
            label,
            std::marker::PhantomData,
        ))
    }

    /// Enqueue immediately. Dropping the acknowledgement never cancels the job.
    pub fn submit<R: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Store) -> Result<R, E> + Send + 'static,
    ) -> impl Future<Output = Result<R, E>> + Send {
        let (tx, rx) = oneshot::channel();
        let label = self.1;
        let sent = self
            .0
            .tx
            .as_ref()
            .expect("live queue")
            .try_send(Box::new(move |store| {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(store)))
                        .unwrap_or_else(|_| {
                            Err(E::worker_error(label, "database operation panicked".into()))
                        });
                let _ = tx.send(result);
            }));
        let busy = matches!(sent, Err(mpsc::TrySendError::Full(_)));
        async move {
            if busy {
                return Err(E::worker_error(label, "database worker busy".into()));
            }
            rx.await
                .map_err(|_| E::worker_error(label, "database worker stopped".into()))?
        }
    }
}
