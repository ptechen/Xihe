//! 交给系统的句柄：共享世界、帧计数器与停止标志。

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use crate::ecs_core::{Resource, World};

use crate::ecs_schedule::command::{Command, CommandQueue};

pub use super::world::WorldHandle;
use super::{Access, SysResult, SystemError, WorldView};

/// 由驱动器与所有系统共享的协作式关停标志。
#[derive(Clone, Default)]
pub struct StopToken(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    reason: OnceLock<Cow<'static, str>>,
    notify: tokio::sync::Notify,
}

impl StopToken {
    /// 一个尚未被触发的令牌。
    pub fn new() -> Self {
        Self::default()
    }

    /// 请求关停，并附带诊断原因。
    pub fn stop(&self, reason: impl Into<Cow<'static, str>>) {
        if self.0.reason.set(reason.into()).is_ok() {
            self.0.notify.notify_waiters();
        }
    }

    /// 一旦请求了关停即为 `true`。
    pub fn is_stopped(&self) -> bool {
        self.0.reason.get().is_some()
    }

    /// 传给 [`StopToken::stop`] 的原因。
    pub fn reason(&self) -> Option<Cow<'static, str>> {
        self.0.reason.get().cloned()
    }

    /// 一旦请求关停即完成；可安全地从多个系统轮询。
    pub async fn wait(&self) {
        loop {
            let notified = self.0.notify.notified();
            if self.is_stopped() {
                return;
            }
            notified.await;
        }
    }

    /// 在关停或超时两者中较早者发生时完成的 Future。
    pub async fn wait_timeout(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.wait()).await.is_ok()
    }
}

impl fmt::Debug for StopToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopToken")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

// 顺序系统可将必须原子提交的结构操作交给调度器。只有调度中的当前帧持有
// 强引用，取消后队列中的闭包失效，后续帧不能接管未执行的任务分派。
#[derive(Default)]
pub(super) struct Boundary {
    access: OnceLock<Access>,
    result: OnceLock<SysResult>,
}

impl Boundary {
    pub(super) fn required_by(&self, access: &Access) -> bool {
        self.access
            .get()
            .is_some_and(|pending| pending.conflicts(access))
    }

    pub(super) async fn commit(boundary: &mut Arc<Self>, ctx: &SystemContext) -> SysResult {
        ctx.apply_commands().await;
        if boundary.access.get().is_some() {
            let result = boundary.result.get().ok_or_else(|| {
                SystemError::new("schedule", "deferred structural operation was removed")
            })?;
            result.clone()?;
            *boundary = Arc::default();
        }
        Ok(())
    }
}

/// 系统所需的一切，克隆廉价，因为每个字段都是句柄。
///
/// 上下文**按值**传递，使系统的 future 拥有它并保持 `Send`——
/// 这是在并行阶段中将它派生到 tokio worker 上的要求。
#[derive(Clone)]
pub struct SystemContext {
    // None 为普通帧，Some([]) 为没有新通知的事件帧，后者仍可交付积压通知。
    pub(crate) woken: Option<Arc<[crate::Entity]>>,
    /// 共享世界。
    pub world: WorldHandle,
    /// 默认在帧末提交的延迟变更。
    pub commands: CommandQueue,
    access: Option<Access>,
    pub(super) boundary: Weak<Boundary>,
    #[cfg(feature = "persist")]
    pub(crate) effect_barriers: Arc<[super::system::EffectBarrier]>,
    /// 实时帧计数器，由驱动器更新。
    frame: Arc<AtomicU64>,
    /// 驱动器启动时间，供基于时间的周期系统使用。
    started: tokio::time::Instant,
    /// 协作式关停标志。
    stop: StopToken,
}

impl SystemContext {
    /// 为驱动器构建一个上下文。
    pub fn new(world: WorldHandle) -> Self {
        Self {
            world,
            commands: CommandQueue::default(),
            woken: None,
            access: None,
            boundary: Weak::new(),
            #[cfg(feature = "persist")]
            effect_barriers: Arc::default(),
            frame: Arc::new(AtomicU64::new(0)),
            started: tokio::time::Instant::now(),
            stop: StopToken::new(),
        }
    }

    /// 本事件帧共享的脏实体索引。直接读取时仍需核对实体世代。普通驱动器返回空列表。
    pub fn woken(&self) -> &[crate::Entity] {
        self.woken.as_deref().unwrap_or_default()
    }

    pub(crate) fn for_system(&self, access: &Access) -> Self {
        Self {
            access: Some(access.clone()),
            boundary: Weak::new(),
            ..self.clone()
        }
    }

    // 未启用帧提交、并行阶段或需要立即隔离错误时，调用方直接执行。
    pub(crate) fn defer_structure(
        &self,
        access: Access,
        action: fn(&mut World) -> SysResult,
    ) -> bool {
        let Some(boundary) = self.boundary.upgrade() else {
            return false;
        };
        if boundary.access.set(access).is_err() {
            return false;
        }
        let owner = self.boundary.clone();
        self.enqueue(move |world| {
            if let Some(boundary) = owner.upgrade() {
                let _ = boundary.result.set(action(world));
            }
        });
        true
    }

    // 外层调度和手动保存可能绑定同一实例。保留继承顺序，每个实例只记录一次。
    #[cfg(feature = "persist")]
    pub(crate) fn extend_effect_barriers(
        &mut self,
        barriers: impl IntoIterator<Item = super::system::EffectBarrier>,
    ) {
        let mut added = Vec::new();
        for barrier in barriers {
            if !self
                .effect_barriers
                .iter()
                .chain(&added)
                .any(|b| Arc::ptr_eq(b, &barrier))
            {
                added.push(barrier);
            }
        }
        if !added.is_empty() {
            self.effect_barriers = self.effect_barriers.iter().cloned().chain(added).collect();
        }
    }

    pub(crate) fn with_default_access(mut self, access: &Option<Access>) -> Self {
        if self.access.is_none() {
            self.access.clone_from(access);
        }
        self
    }

    fn effective_access(&self) -> &Access {
        static FULL: std::sync::LazyLock<Access> = std::sync::LazyLock::new(Access::exclusive);
        self.access.as_ref().unwrap_or(&FULL)
    }

    /// 按当前系统在调度器中的实际声明借用列。请在等待 I/O 前释放。
    pub async fn view(&self) -> WorldView {
        self.world.view(self.effective_access()).await
    }

    /// 仅在同步闭包期间借用系统声明的列。
    pub async fn with_view<R>(&self, f: impl FnOnce(&mut WorldView) -> R) -> R {
        self.world.with_access(self.effective_access(), f).await
    }

    /// 用一个共享的帧计数器替换当前的（由驱动器使用）。
    pub fn with_frame_counter(mut self, frame: Arc<AtomicU64>) -> Self {
        self.frame = frame;
        self
    }

    /// 替换停止标志。
    pub fn with_stop_token(mut self, stop: StopToken) -> Self {
        self.stop = stop;
        self
    }

    /// 当前帧号，从 0 开始。
    #[inline]
    pub fn frame_number(&self) -> u64 {
        self.frame.load(Ordering::Acquire)
    }

    /// 推进共享帧计数器并返回新值。
    pub fn advance_frame(&self) -> u64 {
        self.frame.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 自驱动器启动以来的时间。
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// 本次运行的停止标志。
    pub fn stop_token(&self) -> &StopToken {
        &self.stop
    }

    /// 一旦请求了关停即为 `true`。
    pub fn is_stopping(&self) -> bool {
        self.stop.is_stopped()
    }

    /// 请求关停整个应用。
    pub fn stop(&self, reason: impl Into<Cow<'static, str>>) {
        self.stop.stop(reason);
    }

    /// 将一个延迟的世界变更入队。
    pub fn enqueue<F>(&self, command: F)
    where
        F: FnOnce(&mut World) + Send + 'static,
    {
        self.commands.push(Command::new(command));
    }

    /// 将一个命名的延迟世界变更入队。
    pub fn enqueue_named(&self, name: impl Into<Cow<'static, str>>, command: Command) {
        let mut command = command;
        if command.description.is_empty() {
            command.description = name.into();
        }
        self.commands.push(command);
    }

    /// 当前队列的命令数量。并行阶段仅统计当前成员的私有命令。
    pub fn pending_commands(&self) -> usize {
        self.commands.len()
    }

    /// 取出当前队列的命令但不应用它们。并行阶段保留前序阶段的命令。
    pub fn take_commands(&self) -> Vec<Command> {
        self.commands.take_all()
    }

    /// 将排队的结构命令作为一批交给世界所有者。调度器在帧末或依赖边界调用它，
    /// 系统在需要自己的写入立即可见时调用它。并行阶段先提交前序阶段，
    /// 再提交当前成员的命令，不会提取其他并行成员的私有命令。
    pub async fn apply_commands(&self) -> usize {
        self.world.commit(&self.commands).await
    }

    /// 以共享世界访问运行 `f`。
    pub async fn with_world<R, F>(&self, f: F) -> R
    where
        F: FnOnce(&World) -> R + Send,
        R: Send,
    {
        let world = self.world.read().await;
        f(&world)
    }

    /// 以独占世界访问运行 `f`。
    pub async fn with_world_mut<R, F>(&self, f: F) -> R
    where
        F: FnOnce(&mut World) -> R + Send,
        R: Send,
    {
        let mut world = self.world.write().await;
        f(&mut world)
    }

    /// 便捷方法：插入一个资源。
    pub async fn insert_resource<R: Resource>(&self, value: R) -> Option<R> {
        self.world.insert_resource(value).await
    }

    /// 只借用指定的资源。系统访问单个资源时优先使用此方法。
    pub async fn with_resource<T: Resource, R>(&self, f: impl FnOnce(Option<&T>) -> R) -> R {
        self.world.with_resource(f).await
    }

    /// 兼容接收完整世界的旧闭包，会借用全部列。单资源访问使用 [`Self::with_resource`]。
    pub async fn read_resource<R, F>(&self, f: F) -> R
    where
        R: Send + Clone,
        F: FnOnce(Option<&crate::ecs_core::World>) -> R + Send,
    {
        let world = self.world.read().await;
        f(Some(&*world))
    }
}

impl fmt::Debug for SystemContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemContext")
            .field("frame", &self.frame_number())
            .field("pending_commands", &self.pending_commands())
            .field("stopping", &self.is_stopping())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counter(usize);

    #[tokio::test]
    async fn commands_apply_at_the_boundary() {
        let ctx = SystemContext::new(WorldHandle::empty());
        ctx.enqueue(|world| {
            let entity = world.spawn();
            world.insert(entity, Counter(1));
        });
        assert_eq!(ctx.pending_commands(), 1);
        assert_eq!(ctx.apply_commands().await, 1);
        assert_eq!(ctx.pending_commands(), 0);
        let world = ctx.world.read().await;
        assert_eq!(world.len(), 1);
        assert_eq!(world.count::<Counter>(), 1);
    }

    #[tokio::test]
    async fn several_readers_coexist() {
        let handle = WorldHandle::empty();
        let a = handle.clone();
        let b = handle.clone();
        let left = handle.read().await;
        let right = b.read().await;
        assert_eq!(left.len(), right.len());
        drop(left);
        drop(right);
        assert!(a.try_write().is_some(), "write lock free once readers drop");
    }

    #[tokio::test]
    async fn stop_token_is_idempotent_and_observable() {
        let token = StopToken::new();
        assert!(!token.is_stopped());
        token.stop("done");
        token.stop("ignored");
        assert!(token.is_stopped());
        assert_eq!(token.reason().as_deref(), Some("done"));
        token.wait().await;
        assert!(token.wait_timeout(Duration::from_millis(5)).await);
    }

    #[tokio::test]
    async fn frame_counter_is_shared_across_clones() {
        let ctx = SystemContext::new(WorldHandle::empty());
        let other = ctx.clone();
        ctx.advance_frame();
        assert_eq!(other.frame_number(), 1);
    }

    #[tokio::test]
    async fn resources_round_trip() {
        let ctx = SystemContext::new(WorldHandle::empty());
        ctx.insert_resource(Counter(7)).await;
        let seen = ctx
            .with_world(|world| world.resource::<Counter>().map(|c| c.0))
            .await;
        assert_eq!(seen, Some(7));
    }
}
