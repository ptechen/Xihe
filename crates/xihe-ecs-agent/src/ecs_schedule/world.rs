//! 执行前移交列，执行后自动归还。每代目录持有稳定的实体索引。
use std::any::TypeId;
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use super::CommandQueue;
use super::access::{Access, BatchAccess, Key, Owners};
use super::directory::Layout;
use super::owner::Request;
use super::publication::{FrameRef, OwnedLayout, Publication};
use crate::ecs_core::{Component, Entity, ReadContext, Resource, Shard, SparseSet, World};
use tokio::sync::{mpsc, oneshot};

// 只传递变更范围。消费者取得相应的读视图后再核对最新的值。
#[derive(Clone, Copy)]
pub(crate) enum WorldEdit {
    Component(TypeId, u16),
    Resource(TypeId),
    All,
}

/// 一个系统借用的列集合。可查询已声明的类型、原地修改已声明写入的值。
/// 未选中的列不可见。新增、移除组件和实体请使用命令队列。
/// 每次操作一次取齐需要的列，释放视图后再请求其他视图或等待外部 I/O。
pub struct WorldView {
    // 字段按声明顺序析构，归还实体索引和所有列之后才释放目录引用。
    pub(super) world: World,
    pub(super) layout: FrameRef,
}

impl Drop for WorldView {
    fn drop(&mut self) {
        self.layout.restore(&mut self.world);
    }
}

impl Deref for WorldView {
    type Target = World;
    fn deref(&self) -> &World {
        &self.world
    }
}

impl World {
    // 仅返回当前视图已借入的分片。按实体写日志消费时无需订阅整个组件列。
    pub(crate) fn projected_shard<T: Component>(&self, shard: Shard) -> Option<&SparseSet<T>> {
        self.storages
            .projections
            .get(&TypeId::of::<T>())?
            .parts
            .get(&shard)?
            .as_any()
            .downcast_ref()
    }

    pub(crate) fn tracks_component<T: Component>(&self) -> bool {
        self.storages
            .projections
            .get(&TypeId::of::<T>())
            .is_some_and(|p| p.revisions.is_some())
    }
    // 令牌记录借用开始时的版本。写分片借出时同步失效，下一次访问必定重读。索引仅保存版本令牌，不保留组件或目录的借用。
    pub(crate) fn changed_shards<T: Component>(
        &self,
        previous: &mut [Option<Arc<()>>; Shard::COUNT],
        mut visit: impl FnMut(Shard, &SparseSet<T>),
    ) -> u16 {
        let id = TypeId::of::<T>();
        let column = self.storages.projections.get(&id);
        let mut changed = 0;
        for shard in Shard::all() {
            let prior = &mut previous[shard.index()];
            let Some((part, revision)) = column.and_then(|c| {
                let part = c.parts.get(&shard)?;
                let tokens = c.revisions.as_ref().expect("tracked read");
                Some((part, tokens[shard.index()].as_ref().expect("tracked shard")))
            }) else {
                if prior.take().is_some() {
                    changed |= shard.bit();
                }
                continue;
            };

            if prior.as_ref().is_none_or(|old| !Arc::ptr_eq(old, revision)) {
                visit(shard, part.as_any().downcast_ref().expect("component type"));
                *prior = Some(revision.clone());
                changed |= shard.bit();
            }
        }
        changed
    }
}
impl WorldView {
    // 视图借用的是完整分片。即使尚未 get_mut，同一分片中的其他实体也无法读取。
    fn announce_writes(&self, access: &Access) {
        if self.layout.edits.get().is_none() {
            return;
        }
        if access.is_exclusive() {
            self.layout.edited(WorldEdit::All);
            return;
        }
        for (&key, mode) in access.columns() {
            if mode.written != 0 {
                self.layout.edited(match key {
                    Key::Component(id) => WorldEdit::Component(id, mode.written),
                    Key::Resource(id) => WorldEdit::Resource(id),
                });
            }
        }
    }

    /// 修改已有组件。未选中或不存在时返回 None，写入只读列时 panic。
    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Option<&mut T> {
        self.world.get_mut::<T>(entity)
    }

    /// 修改已有资源。未选中或不存在时返回 None，写入只读列时 panic。
    pub fn resource_mut<T: Resource>(&mut self) -> Option<&mut T> {
        self.world.resource_mut::<T>()
    }

    /// 遍历可写组件列。
    pub fn edit<T: Component, F: FnMut(Entity, &mut T)>(&mut self, f: F) {
        self.world.edit::<T, _>(f);
    }

    /// 遍历可写组件列，同时读取已声明的其他列。
    pub fn edit_with<T: Component, F: FnMut(Entity, &mut T, &ReadContext<'_>)>(&mut self, f: F) {
        self.world.edit_with::<T, _>(f);
    }
}

/// 完整世界的只读守卫。释放时归还所有列。
pub struct WorldReadGuard(WorldView);

impl Deref for WorldReadGuard {
    type Target = World;
    fn deref(&self) -> &World {
        &self.0
    }
}

/// 结构变更使用的完整世界写守卫。即使闭包 panic，析构时也会归还世界。
pub struct WorldWriteGuard {
    world: World,
    layout: OwnedLayout,
}

impl WorldWriteGuard {
    pub(super) fn new(mut layout: OwnedLayout) -> Self {
        Self {
            world: layout.take_world(),
            layout,
        }
    }
}

impl Deref for WorldWriteGuard {
    type Target = World;
    fn deref(&self) -> &World {
        &self.world
    }
}

impl DerefMut for WorldWriteGuard {
    fn deref_mut(&mut self) -> &mut World {
        &mut self.world
    }
}

impl Drop for WorldWriteGuard {
    fn drop(&mut self) {
        let edits = std::mem::take(&mut self.layout.edits);
        *self.layout = std::mem::take(&mut self.world).into();
        self.layout.edits = edits;
        self.layout.edited(WorldEdit::All);
    }
}

/// 运行阶段的访问句柄。组件、资源按声明借用，结构变更在提交边界进行。
#[derive(Clone)]
pub struct WorldHandle {
    pub(super) source: Arc<Publication>,
    pub(super) owner: Option<mpsc::UnboundedSender<Request>>,
}

impl Default for WorldHandle {
    fn default() -> Self {
        Self::new(World::new())
    }
}

impl WorldHandle {
    /// 按列接管一个已有世界，不复制任何组件或资源值。
    pub fn new(world: World) -> Self {
        Self {
            source: Arc::new(Publication::new(world)),
            owner: None,
        }
    }

    pub(crate) async fn edits(&self) -> tokio::sync::broadcast::Receiver<WorldEdit> {
        self.source
            .view()
            .await
            .edits
            .get_or_init(|| tokio::sync::broadcast::channel(64).0)
            .subscribe()
    }

    /// 包装一个空世界。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 一次取得声明的列与分片。数据就绪前不占用任何其他列。
    pub async fn view(&self, access: &Access) -> WorldView {
        let view = self.acquire_view(access).await;
        view.announce_writes(access);
        view
    }

    async fn acquire_view(&self, access: &Access) -> WorldView {
        self.acquire_batch(&[access], access, None)
            .await
            .pop()
            .unwrap()
    }

    async fn acquire_batch(
        &self,
        requests: &[&Access],
        union: &Access,
        owners: Option<&Owners>,
    ) -> Vec<WorldView> {
        loop {
            if let Some(views) =
                Layout::borrow(self.source.view().await, requests, union, owners).await
            {
                return views;
            }
        }
    }

    pub(super) async fn batch(&self, requests: &[&Access], batch: &BatchAccess) -> Vec<WorldView> {
        let views = self
            .acquire_batch(requests, &batch.union, batch.owners.as_ref())
            .await;
        if let Some(view) = views.first() {
            view.announce_writes(&batch.union);
        }
        views
    }

    /// 在同步闭包中使用列，返回后立即释放守卫。
    pub async fn with_access<R>(&self, access: &Access, f: impl FnOnce(&mut WorldView) -> R) -> R {
        let mut view = self.view(access).await;
        f(&mut view)
    }

    // 仅供内部复用接受 &mut World 的已有业务逻辑。只能原地修改已有值，
    // 禁止取走 World 或改变结构。对外用 WorldView 限制可调用的方法。
    pub(crate) async fn with_existing<R>(
        &self,
        access: &Access,
        f: impl FnOnce(&mut World) -> R,
    ) -> R {
        // 内部同步写回已由调用者更新路由，避免重新排队同一分片的其他任务。
        let mut view = self.acquire_view(access).await;
        f(&mut view.world)
    }

    /// 读取完整世界。与所有只读视图兼容。
    pub async fn read(&self) -> WorldReadGuard {
        WorldReadGuard(self.view(&Access::read_only()).await)
    }

    /// 延长完整读视图的生命周期会推迟结构提交。跨帧查询应使用 [`crate::App::watch`]。
    pub async fn read_owned(self) -> WorldReadGuard {
        self.read().await
    }

    // 独立上下文直接负责收回目录。驱动器管理的上下文必须经由提交端。
    async fn exclusive(&self) -> OwnedLayout {
        if let Some(owner) = &self.owner {
            let (tx, rx) = oneshot::channel();
            owner
                .send(Request::Exclusive(tx))
                .expect("driver no longer active");
            return rx.await.expect("structural request outlived its driver");
        }
        self.source.reclaim().await
    }

    pub(crate) async fn commit(&self, commands: &CommandQueue) -> usize {
        if commands.batch_is_empty() {
            return 0;
        }
        if let Some(owner) = &self.owner {
            let (tx, rx) = oneshot::channel();
            // 驱动器结束时不再对旧目录执行命令。未接收的队列仍归调用方。
            if owner.send(Request::Commit(commands.clone(), tx)).is_err() {
                return 0;
            }
            return match rx.await {
                Ok(Ok(count)) => count,
                Ok(Err(panic)) => std::panic::resume_unwind(panic),
                Err(_) => 0,
            };
        }
        match self.source.commit(commands).await {
            Ok(count) => count,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// 显式结构边界，兼容需要立即修改结构的旧系统。外部写入使用 [`crate::App::commands`]。
    ///
    /// # Panics
    /// 系统的运行期句柄在对应驱动器退出后不能再请求结构写入。
    pub async fn write(&self) -> WorldWriteGuard {
        WorldWriteGuard::new(self.exclusive().await)
    }

    /// 非阻塞地尝试读取完整世界。
    pub fn try_read(&self) -> Option<WorldReadGuard> {
        Layout::try_read(self.source.try_view()?).map(WorldReadGuard)
    }

    /// 独立上下文可尝试直接收回世界。应用运行期间只允许驱动器处理结构请求。
    pub fn try_write(&self) -> Option<WorldWriteGuard> {
        if self.owner.is_some() {
            return None;
        }
        self.source.try_reclaim().map(WorldWriteGuard::new)
    }

    /// 当前无法获取完整读视图时为 true。
    pub fn is_write_locked(&self) -> bool {
        self.try_read().is_none()
    }

    /// 可克隆的共享句柄。底层列目录不直接暴露。
    pub fn inner(&self) -> &Self {
        self
    }

    /// 同步尝试读取完整世界。
    pub fn blocking_read<R>(&self, f: impl FnOnce(&World) -> R) -> Option<R> {
        self.try_read().map(|guard| f(&guard))
    }

    /// 共享访问实体所属的组件分片。
    pub async fn with_component<T: Component, R>(
        &self,
        entity: Entity,
        f: impl FnOnce(Option<&T>) -> R,
    ) -> R {
        let view = self.view(&Access::read_shard::<T>(Shard::of(entity))).await;
        f(view.get::<T>(entity))
    }

    /// 仅独占该实体所属的组件分片。
    pub async fn with_component_mut<T: Component, R>(
        &self,
        entity: Entity,
        f: impl FnOnce(Option<&mut T>) -> R,
    ) -> R {
        let mut view = self
            .view(&Access::write_shard::<T>(Shard::of(entity)))
            .await;
        f(view.get_mut::<T>(entity))
    }

    /// 只读一个资源。
    pub async fn with_resource<T: Resource, R>(&self, f: impl FnOnce(Option<&T>) -> R) -> R {
        let view = self.view(&Access::read_resource::<T>()).await;
        f(view.resource::<T>())
    }

    async fn register<T: Resource>(&self, init: impl FnOnce() -> T) -> bool {
        let mut layout = if let Some(owner) = &self.owner {
            let (tx, rx) = oneshot::channel();
            owner
                .send(Request::Register(tx))
                .expect("driver no longer active");
            rx.await.expect("registration outlived its driver")
        } else {
            self.source.withdraw_next().await
        };
        layout.publish_resource(init)
    }

    /// 修改单个资源，缺失时先初始化。
    pub async fn with_resource_or_default<T: Resource + Default, R>(
        &self,
        f: impl FnOnce(&mut T) -> R,
    ) -> R {
        let access = Access::write_resource::<T>();
        loop {
            let mut view = self.view(&access).await;
            if let Some(value) = view.resource_mut::<T>() {
                return f(value);
            }
            drop(view);
            self.register(T::default).await;
        }
    }

    /// 只替换指定资源，返回原值。
    pub async fn insert_resource<T: Resource>(&self, value: T) -> Option<T> {
        let access = Access::write_resource::<T>();
        let mut value = Some(value);
        loop {
            let mut view = self.view(&access).await;
            if let Some(old) = view.resource_mut::<T>() {
                return Some(std::mem::replace(old, value.take().unwrap()));
            }
            drop(view);
            if self.register(|| value.take().unwrap()).await {
                return None;
            }
        }
    }
}

impl fmt::Debug for WorldHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorldHandle")
            .field("locked", &self.is_write_locked())
            .finish()
    }
}
