//! 每代目录固定实体索引。已知目标的提交复用未修改的槽位，旧视图可继续访问它们。
//! 完整写守卫、任意闭包和最终回收需要等待全部世代归还。
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use arc_swap::ArcSwapOption;
use tokio::sync::Notify;

use super::directory::{Commit, Layout};
use super::{CommandQueue, WorldWriteGuard};
use crate::ecs_core::World;

pub(super) struct Publication {
    current: ArcSwapOption<Layout>,
    published: Notify,
    returned: Notify,
}

impl Publication {
    pub(super) fn new(world: World) -> Self {
        Self {
            current: ArcSwapOption::from_pointee(Layout::from(world)),
            published: Notify::new(),
            returned: Notify::new(),
        }
    }

    pub(super) fn try_view(self: &Arc<Self>) -> Option<FrameRef> {
        let frame = self.current.load_full()?;
        Some(FrameRef {
            frame: Some(frame),
            source: self.clone(),
        })
    }

    pub(super) async fn view(self: &Arc<Self>) -> FrameRef {
        loop {
            let next = self.published.notified();
            if let Some(frame) = self.try_view() {
                return frame;
            }
            next.await;
        }
    }

    // 撤回发布后不再发放旧目录。取消等待时归还同一代目录。
    fn withdraw(self: &Arc<Self>) -> Option<OwnedLayout> {
        let frame = self.current.swap(None)?;
        Some(OwnedLayout {
            frame: Some(frame),
            source: self.clone(),
        })
    }

    pub(super) fn try_reclaim(self: &Arc<Self>) -> Option<OwnedLayout> {
        let mut pending = self.withdraw()?;
        pending.unique().then_some(pending)
    }

    pub(super) async fn withdraw_next(self: &Arc<Self>) -> OwnedLayout {
        loop {
            let next = self.published.notified();
            if let Some(frame) = self.withdraw() {
                return frame;
            }
            next.await;
        }
    }

    pub(super) async fn reclaim(self: &Arc<Self>) -> OwnedLayout {
        self.withdraw_next().await.wait_unique().await
    }

    pub(super) async fn commit(
        self: &Arc<Self>,
        commands: &CommandQueue,
    ) -> std::thread::Result<usize> {
        let mut queued = false;
        let pending = loop {
            let mut pending = self.withdraw_next().await;
            match Layout::try_commit(pending.frame.as_mut().unwrap(), commands) {
                Commit::Applied(result) => return result,
                Commit::Busy(access) if !queued => {
                    // 目标分片忙时先归还目录。取得一次公平排队机会后重验完整批次，
                    // 若其他写者再次抢先，按完整结构边界推进，避免两个提交循环让行。
                    drop(pending);
                    drop(Layout::borrow(self.view().await, &[&access], &access, None).await);
                    queued = true;
                }
                Commit::Full | Commit::Busy(_) => break pending,
            }
        };
        let mut world = WorldWriteGuard::new(pending.wait_unique().await);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            commands.apply_batch(&mut world)
        }))
    }

    fn publish(&self, frame: Arc<Layout>) {
        self.current.store(Some(frame));
        self.published.notify_waiters();
    }
}

#[derive(Clone)]
pub(super) struct FrameRef {
    frame: Option<Arc<Layout>>,
    source: Arc<Publication>,
}

impl Deref for FrameRef {
    type Target = Layout;
    fn deref(&self) -> &Layout {
        self.frame.as_deref().expect("active frame")
    }
}

impl Drop for FrameRef {
    fn drop(&mut self) {
        drop(self.frame.take());
        self.source.returned.notify_one();
    }
}

// 增量提交按需复制目录。完整收回必须先通过 unique 检查。
// 如果 future 在等待读者时取消，Drop 原样发布旧目录，不必等其他视图归还。
pub(super) struct OwnedLayout {
    frame: Option<Arc<Layout>>,
    source: Arc<Publication>,
}

impl OwnedLayout {
    fn unique(&mut self) -> bool {
        Arc::get_mut(self.frame.as_mut().expect("withdrawn layout"))
            .is_some_and(|layout| layout.last_generation())
    }

    async fn wait_unique(mut self) -> Self {
        while !self.unique() {
            self.source.returned.notified().await;
        }
        self
    }

    pub(super) fn publish_resource<T: crate::ecs_core::Resource>(
        &mut self,
        init: impl FnOnce() -> T,
    ) -> bool {
        Layout::successor(self.frame.as_mut().unwrap()).register(init)
    }
}

impl Deref for OwnedLayout {
    type Target = Layout;
    fn deref(&self) -> &Layout {
        self.frame.as_deref().expect("owned layout")
    }
}

impl DerefMut for OwnedLayout {
    fn deref_mut(&mut self) -> &mut Layout {
        Arc::get_mut(self.frame.as_mut().expect("owned layout")).expect("all views returned")
    }
}

impl Drop for OwnedLayout {
    fn drop(&mut self) {
        self.source
            .publish(self.frame.take().expect("owned layout"));
    }
}
