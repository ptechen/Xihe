//! 延迟的世界变更。

use std::any::TypeId;
use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Mutex};

use super::access::{Access, Key};
use crate::ecs_core::{Bundle, Component, Entity, Shard, World};

pub(super) enum Target {
    Opaque,
    Component(TypeId, Shard),
    Spawn(Option<Vec<TypeId>>, bool),
    Despawn(Entity),
}

impl Target {
    fn required_by(&self, access: &Access) -> bool {
        match self {
            Self::Opaque => false,
            Self::Component(id, shard) => access.modes(Key::Component(*id)).mode(*shard).is_some(),
            Self::Spawn(..) | Self::Despawn(_) if access.all_read || access.is_exclusive() => true,
            Self::Spawn(Some(types), _) => types
                .iter()
                .any(|id| access.columns().contains_key(&Key::Component(*id))),
            Self::Spawn(None, _) => access
                .columns()
                .keys()
                .any(|key| matches!(key, Key::Component(_))),
            Self::Despawn(entity) => access.columns().iter().any(|(key, modes)| {
                matches!(key, Key::Component(_)) && modes.mode(Shard::of(*entity)).is_some()
            }),
        }
    }
}

/// 交给 World 所有者的结构变更。持有视图的系统可以先入队，
/// 释放视图后再统一提交，以免等待自己尚未归还的列。
pub struct Command {
    /// 人类可读的用途，显示在 trace 与错误报告中。
    pub description: Cow<'static, str>,
    action: Box<dyn FnOnce(&mut World) + Send>,
    // 已知目标的组件变更可以在后续阶段首次依赖它时提前提交。
    pub(super) target: Target,
}

impl Command {
    /// 将一个闭包包装为命令。
    pub fn new<F>(action: F) -> Self
    where
        F: FnOnce(&mut World) + Send + 'static,
    {
        Self {
            description: Cow::Borrowed(""),
            action: Box::new(action),
            target: Target::Opaque,
        }
    }

    /// 包装一个闭包并为它命名。
    pub fn with_description(mut self, description: impl Into<Cow<'static, str>>) -> Self {
        self.description = description.into();
        self
    }

    /// 针对 `world` 运行该命令。
    pub fn apply(self, world: &mut World) {
        (self.action)(world);
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Command")
            .field("description", &self.description)
            .finish_non_exhaustive()
    }
}

/// [`Command`] 的多生产者队列，由克隆的系统上下文共享。
#[derive(Clone, Default)]
pub struct CommandQueue {
    signal: Option<Arc<tokio::sync::Notify>>,
    inner: Arc<Mutex<Vec<Command>>>,
    // 并行阶段显式提交时先处理上游。成员的读、写和取出操作始终只访问本地队列。
    earlier: Option<Arc<Self>>,
}

/// 结构性变更缓冲区。与已有 CommandQueue 使用同一份实现。
pub type CommandBuffer = CommandQueue;

impl CommandQueue {
    /// 一个空队列。
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn external(signal: Arc<tokio::sync::Notify>) -> Self {
        Self {
            signal: Some(signal),
            ..Self::new()
        }
    }

    pub(super) fn isolated(&self) -> Self {
        Self {
            earlier: Some(Arc::new(self.clone())),
            ..Self::new()
        }
    }

    pub(super) fn batch_is_empty(&self) -> bool {
        self.is_empty()
            && self
                .earlier
                .as_ref()
                .is_none_or(|queue| queue.batch_is_empty())
    }

    // 先检查完整批次，只有选中的槽位全部可用后才移走命令。
    pub(super) fn try_batch(&self) -> Option<std::sync::MutexGuard<'_, Vec<Command>>> {
        if self
            .earlier
            .as_ref()
            .is_some_and(|queue| !queue.batch_is_empty())
        {
            return None;
        }
        self.inner.try_lock().ok()
    }

    // 获得结构写权限后才取出命令，取消等待不会丢失上游命令。
    pub(super) fn apply_batch(&self, world: &mut World) -> usize {
        let earlier = self
            .earlier
            .as_ref()
            .map_or(0, |queue| queue.apply_batch(world));
        earlier + self.apply(world)
    }

    /// 将一个命令入队。
    pub fn push(&self, command: Command) {
        // 该锁只为一次 `Vec` push 持有，绝不跨 await。
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(command);
        if let Some(signal) = &self.signal {
            signal.notify_one();
        }
    }

    pub(crate) fn append(&self, commands: Vec<Command>) {
        if !commands.is_empty() {
            let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if queue.is_empty() {
                *queue = commands;
            } else {
                queue.extend(commands);
            }
        }
    }

    /// 直接将一个闭包入队。
    pub fn enqueue<F>(&self, action: F)
    where
        F: FnOnce(&mut World) + Send + 'static,
    {
        self.push(Command::new(action));
    }

    /// 在提交时分配实体并插入组件。
    pub fn spawn<B: Bundle + 'static>(&self, bundle: B) {
        let mut command = Command::new(move |world| {
            world.spawn_with(bundle);
        });
        command.target = Target::Spawn(B::component_types(), B::tuple_bundle().is_some());
        self.push(command);
    }

    /// 在提交时回收实体，忽略已过期的句柄。
    pub fn despawn(&self, entity: Entity) {
        let mut command = Command::new(move |world| {
            world.despawn(entity);
        });
        command.target = Target::Despawn(entity);
        self.push(command);
    }

    /// 在提交时为仍然存活的实体新增或替换组件。
    pub fn insert<T: Component>(&self, entity: Entity, value: T) {
        self.insert_tracked(entity, value, None);
    }

    /// 组件在帧边界写入成功后再标记实体。外部命令在本事件帧生效，系统延迟命令在后续帧生效。
    pub fn insert_and_wake<T: Component>(
        &self,
        entity: Entity,
        value: T,
        wakes: &super::WakeQueue,
    ) {
        self.insert_tracked(entity, value, Some(wakes.clone()));
    }

    fn insert_tracked<T: Component>(
        &self,
        entity: Entity,
        value: T,
        wakes: Option<super::WakeQueue>,
    ) {
        let mut command = Command::new(move |world| {
            world.insert(entity, value);
            if let Some(wakes) = wakes
                && world.is_alive(entity)
            {
                wakes.mark(entity);
            }
        });
        command.target = Target::Component(TypeId::of::<T>(), Shard::of(entity));
        self.push(command);
    }

    /// 在提交时移除组件。
    pub fn remove<T: Component>(&self, entity: Entity) {
        let mut command = Command::new(move |world| {
            world.remove::<T>(entity);
        });
        command.target = Target::Component(TypeId::of::<T>(), Shard::of(entity));
        self.push(command);
    }

    // 一起提交所有更早的命令，避免改变命令之间的先后顺序。
    pub(super) fn required_by(&self, access: &Access) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|cmd| cmd.target.required_by(access))
    }

    /// 移除每个排队的命令。
    pub fn take_all(&self) -> Vec<Command> {
        std::mem::take(
            &mut *self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    // 通常只有阶段持有最后一个引用。成员将队列克隆给其他任务时仍按原有语义取出。
    pub(super) fn into_commands(self) -> Vec<Command> {
        match Arc::try_unwrap(self.inner) {
            Ok(queue) => queue.into_inner().unwrap_or_else(|e| e.into_inner()),
            Err(queue) => std::mem::take(&mut *queue.lock().unwrap_or_else(|e| e.into_inner())),
        }
    }

    /// 待定命令的数量。
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// 没有待定项时为 `true`。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 取出每个命令并针对 `world` 运行。
    pub fn apply(&self, world: &mut World) -> usize {
        let pending = self.take_all();
        let count = pending.len();
        for command in pending {
            command.apply(world);
        }
        count
    }
}

impl fmt::Debug for CommandQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandQueue")
            .field("pending", &self.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mark(u32);

    #[test]
    fn queue_is_multi_producer_and_applies_in_order() {
        let queue = CommandQueue::new();
        let producer = queue.clone();
        producer.enqueue(|world| {
            let e = world.spawn();
            world.insert(e, Mark(1));
        });
        queue.enqueue(|world| {
            let e = world.spawn();
            world.insert(e, Mark(2));
        });
        assert_eq!(queue.len(), 2);
        let mut world = World::new();
        assert_eq!(queue.apply(&mut world), 2);
        assert!(queue.is_empty());
        assert_eq!(world.count::<Mark>(), 2);
        let mut marks: Vec<u32> = world.query::<&Mark>().map(|mark| mark.0).collect();
        marks.sort_unstable();
        assert_eq!(marks, [1, 2]);
    }

    #[test]
    fn descriptions_survive() {
        let command = Command::new(|_world| ()).with_description("spawn agent");
        assert_eq!(command.description, "spawn agent");
        assert!(format!("{command:?}").contains("spawn agent"));
    }
}
