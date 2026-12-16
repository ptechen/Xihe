//! 执行前移交列，执行后自动归还。结构读守卫让实体索引在整个视图生命周期保持稳定。
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use super::access::Access;
use super::directory::Layout;
use crate::ecs_core::{Component, Entity, ReadContext, Resource, Shard, World};

/// 一个系统借用的列集合。可查询已声明的类型、原地修改已声明写入的值。
/// 未选中的列不可见。新增、移除组件和实体请使用命令队列。
/// 每次操作一次取齐需要的列，释放视图后再请求其他视图或等待外部 I/O。
pub struct WorldView {
    // 字段按声明顺序析构，归还实体索引和所有列之后才允许结构变更。
    pub(super) world: World,
    pub(super) layout: Arc<OwnedRwLockReadGuard<Layout>>,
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

impl WorldView {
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
    layout: OwnedRwLockWriteGuard<Layout>,
}

impl WorldWriteGuard {
    fn new(mut layout: OwnedRwLockWriteGuard<Layout>) -> Self {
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
        *self.layout = std::mem::take(&mut self.world).into();
    }
}

/// 共享实体索引与组件、资源的所有权目录。
#[derive(Clone, Default)]
pub struct WorldHandle(Arc<RwLock<Layout>>);

impl WorldHandle {
    /// 按列接管一个已有世界，不复制任何组件或资源值。
    pub fn new(world: World) -> Self {
        Self(Arc::new(RwLock::new(world.into())))
    }

    /// 包装一个空世界。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 一次取得声明的列与分片。数据就绪前不占用任何其他列。
    pub async fn view(&self, access: &Access) -> WorldView {
        Layout::borrow(self.0.clone().read_owned().await, &[access], access)
            .await
            .pop()
            .unwrap()
    }

    pub(super) async fn batch(&self, requests: &[&Access], union: &Access) -> Vec<WorldView> {
        Layout::borrow(self.0.clone().read_owned().await, requests, union).await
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
        let mut view = self.view(access).await;
        f(&mut view.world)
    }

    /// 读取完整世界。与所有只读视图兼容。
    pub async fn read(&self) -> WorldReadGuard {
        WorldReadGuard(self.view(&Access::read_only()).await)
    }

    /// 供外部任务长期持有的完整世界读守卫。
    pub async fn read_owned(self) -> WorldReadGuard {
        self.read().await
    }

    /// 独占完整世界，用于结构变更及兼容旧系统。
    pub async fn write(&self) -> WorldWriteGuard {
        WorldWriteGuard::new(self.0.clone().write_owned().await)
    }

    /// 非阻塞地尝试读取完整世界。
    pub fn try_read(&self) -> Option<WorldReadGuard> {
        Layout::try_read(self.0.clone().try_read_owned().ok()?).map(WorldReadGuard)
    }

    /// 非阻塞地尝试独占完整世界。
    pub fn try_write(&self) -> Option<WorldWriteGuard> {
        self.0
            .clone()
            .try_write_owned()
            .ok()
            .map(WorldWriteGuard::new)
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
            self.0.write().await.register(T::default);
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
            if self.0.write().await.register(|| value.take().unwrap()) {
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
