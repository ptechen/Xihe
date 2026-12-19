//! 显式标记需要处理的实体。按最早截止时间去重，用 Tokio 定时器等待下一批。
use super::SysResult;
use crate::ecs_core::Component;
use crate::{Access, CommandBuffer, Entity, Shard, System, SystemContext, SystemSpec};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

#[derive(Default)]
struct Pending {
    by_id: HashMap<Entity, Instant>,
    due: BTreeSet<(Instant, Entity)>,
}

/// 一个应用的事件入口。队列只保留实体句柄和期限，跨次运行保留未到期的事件。
#[derive(Clone, Default)]
pub struct WakeQueue {
    pending: Arc<Mutex<Pending>>,
    pub(crate) signal: Arc<Notify>,
}

impl WakeQueue {
    /// 标记实体已变化。重复通知在本批合并。
    pub fn mark(&self, entity: Entity) {
        self.at(entity, Instant::now());
    }

    /// 在指定延迟后唤醒。超过时钟表示范围时返回 false。
    pub fn after(&self, entity: Entity, delay: Duration) -> bool {
        let Some(deadline) = Instant::now().checked_add(delay) else {
            return false;
        };
        self.at(entity, deadline);
        true
    }

    /// 同一实体存在多个期限时取最早的一个。
    pub fn at(&self, entity: Entity, deadline: Instant) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(&old) = pending.by_id.get(&entity) {
            if old <= deadline {
                return;
            }
            pending.due.remove(&(old, entity));
        }
        pending.by_id.insert(entity, deadline);
        pending.due.insert((deadline, entity));
        drop(pending);
        self.signal.notify_one();
    }

    /// 撤销尚未分发的通知。
    pub fn cancel(&self, entity: Entity) -> bool {
        let mut pending = self.pending.lock().unwrap();
        let Some(old) = pending.by_id.remove(&entity) else {
            return false;
        };
        pending.due.remove(&(old, entity));
        drop(pending);
        self.signal.notify_one();
        true
    }

    /// 尚未分发的不同实体数。
    pub fn pending(&self) -> usize {
        self.pending.lock().unwrap().by_id.len()
    }

    pub(crate) async fn wait(&self, commands: &CommandBuffer, listener: Option<Instant>) {
        loop {
            let changed = self.signal.notified();
            if !commands.is_empty() {
                return;
            }
            let deadline = self.pending.lock().unwrap().due.first().copied();
            if let Some(time) = deadline
                .map(|(time, _)| time)
                .into_iter()
                .chain(listener)
                .min()
            {
                if time <= Instant::now() {
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep_until(time) => {},
                    _ = changed => {},
                }
            } else {
                changed.await;
            }
        }
    }

    pub(crate) fn take(&self) -> Batch {
        let mut pending = self.pending.lock().unwrap();
        let now = Instant::now();
        let mut ids = Vec::new();
        while let Some(&(time, id)) = pending.due.first() {
            if time > now {
                break;
            }
            pending.due.pop_first();
            pending.by_id.remove(&id);
            ids.push(id);
        }
        Batch {
            queue: self.clone(),
            ids: ids.into(),
            completed: false,
        }
    }
}

// 帧执行失败或取消时重新标记脏实体。回调须能安全地再次检查状态。
pub(crate) struct Batch {
    queue: WakeQueue,
    pub(crate) ids: Arc<[Entity]>,
    pub(crate) completed: bool,
}

impl Drop for Batch {
    fn drop(&mut self) {
        if !self.completed {
            for &id in self.ids.iter() {
                self.queue.mark(id);
            }
        }
    }
}

struct OnWake<T> {
    name: String,
    deferred: BTreeSet<Entity>,
    run: Box<dyn Fn(Entity, &mut T, &CommandBuffer) + Send + Sync>,
}

#[async_trait::async_trait]
impl<T: Component> System for OnWake<T> {
    fn name(&self) -> &str {
        &self.name
    }
    fn access(&self) -> Access {
        Access::write_component::<T>()
    }
    fn deferred_wakes(&mut self) -> Option<&mut BTreeSet<Entity>> {
        Some(&mut self.deferred)
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if self.deferred.is_empty() && ctx.woken().is_empty() {
            return Ok(());
        }
        let fresh = ctx.woken().iter().filter(|id| !self.deferred.contains(id));
        let ids = self.deferred.iter().chain(fresh);
        let mask = ids
            .clone()
            .fold(0u16, |bits, &id| bits | Shard::of(id).bit());
        let access = Shard::all()
            .filter(|s| mask & s.bit() != 0)
            .fold(Access::empty(), |access, s| access.and_write_shard::<T>(s));
        ctx.world
            .with_access(&access, |view| {
                for &id in ids {
                    if let Some(component) = view.get_mut::<T>(id) {
                        (self.run)(id, component, &ctx.commands);
                    }
                }
            })
            .await;
        self.deferred.clear();
        Ok(())
    }
}

impl SystemSpec {
    /// 只查询收到通知且仍有 T 的实体。跳过已回收的世代和不存在的组件。
    /// 指定周期时独立合并未到期的通知，跨 run_events 保留到下一次执行。
    pub fn on_wake<T: Component>(
        name: impl Into<String>,
        run: impl Fn(Entity, &mut T, &CommandBuffer) + Send + Sync + 'static,
    ) -> Self {
        let name = name.into();
        Self::new(
            name.clone(),
            OnWake {
                name,
                deferred: BTreeSet::new(),
                run: Box::new(run),
            },
        )
    }
}
