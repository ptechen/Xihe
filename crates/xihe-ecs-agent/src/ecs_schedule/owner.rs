//! 驱动器持有唯一的结构提交端。调度中的系统只持有已发布目录的读取端和请求发送端。
//! 与系统 future 一起轮询，等待分片归还时仍能推进持有这些分片的系统。
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};

use super::publication::{OwnedLayout, Publication};
use super::{CommandQueue, WorldHandle};
use crate::World;

pub(super) enum Request {
    Commit(CommandQueue, oneshot::Sender<std::thread::Result<usize>>),
    // 兼容同步 with_world_mut 和资源首次注册。归还所有权后才能开始下一批。
    Exclusive(oneshot::Sender<OwnedLayout>),
    Register(oneshot::Sender<OwnedLayout>),
}

pub(crate) struct WorldOwner {
    source: Arc<Publication>,
    requests: mpsc::UnboundedReceiver<Request>,
}

impl WorldOwner {
    pub(crate) fn new(world: World) -> (Self, WorldHandle) {
        let source = Arc::new(Publication::new(world));
        let (tx, requests) = mpsc::unbounded_channel();
        let handle = WorldHandle {
            source: source.clone(),
            owner: Some(tx),
        };
        (Self { source, requests }, handle)
    }

    pub(crate) async fn drive<F: Future>(&mut self, systems: F) -> F::Output {
        tokio::pin!(systems);
        tokio::select! {
            result = &mut systems => result,
            () = self.serve() => systems.await,
        }
    }

    async fn serve(&mut self) {
        while let Some(request) = self.requests.recv().await {
            match request {
                Request::Commit(commands, mut reply) => {
                    tokio::select! {
                        biased;
                        _ = reply.closed() => continue,
                        result = self.source.commit(&commands) => { let _ = reply.send(result); }
                    }
                }
                Request::Register(mut reply) => {
                    tokio::select! {
                        biased;
                        _ = reply.closed() => continue,
                        layout = self.source.withdraw_next() => { let _ = reply.send(layout); }
                    }
                }
                Request::Exclusive(mut reply) => {
                    tokio::select! {
                        biased;
                        _ = reply.closed() => continue,
                        layout = self.source.reclaim() => { let _ = reply.send(layout); }
                    }
                }
            }
        }
    }

    fn close(&mut self) {
        // 回收可能还要等待借出的列。先关闭队列，避免遗留请求永远等待。
        self.requests.close();
        while self.requests.try_recv().is_ok() {}
    }

    pub(crate) fn try_finish(&mut self) -> Option<World> {
        self.close();
        Some(self.source.try_reclaim()?.take_world())
    }

    pub(crate) async fn finish(&mut self) -> World {
        self.close();
        self.source.reclaim().await.take_world()
    }
}
