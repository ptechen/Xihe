//! 将同步 SQLite 操作交给独占连接的后台线程。
use crate::ecs_schedule::{SysResult, SystemError};
use rusqlite::Connection;
use tokio::sync::oneshot;

type Operation = Box<dyn FnOnce(&mut Connection) + Send>;

// 一个打开的槽位独占一条连接，按入队顺序执行。最后一个句柄释放后，线程清空队列并退出。
#[derive(Clone)]
pub(crate) struct DatabaseWorker(std::sync::mpsc::Sender<Operation>, &'static str);

impl DatabaseWorker {
    pub(crate) fn start(mut connection: Connection, label: &'static str) -> SysResult<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<Operation>();
        std::thread::Builder::new()
            .name(format!("xihe-{label}"))
            .spawn(move || {
                for run in rx {
                    run(&mut connection);
                }
            })
            .map_err(|e| SystemError::new(label, e.to_string()))?;
        Ok(Self(tx, label))
    }

    // 先同步入队再返回确认 future，调用者不必持有任务表读锁等待磁盘。
    pub(crate) fn submit<R: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> SysResult<R> + Send + 'static,
    ) -> impl Future<Output = SysResult<R>> + Send {
        let (tx, rx) = oneshot::channel();
        let label = self.1;
        let _ = self.0.send(Box::new(move |connection| {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(connection)))
                    .unwrap_or_else(|_| {
                        Err(SystemError::new(label, "database operation panicked"))
                    });
            let _ = tx.send(result);
        }));
        async move {
            rx.await
                .map_err(|_| SystemError::new(label, "database worker stopped"))?
        }
    }
}
