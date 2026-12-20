//! 系统被允许触碰世界的哪些部分。

use crate::ecs_core::Shard;
use std::any::TypeId;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

// 所有操作使用同一顺序。相同 Rust 类型的组件和资源各有独立的键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Component(TypeId),
    Resource(TypeId),
}

// 固定批次在编排时确定每个槽位交给谁。一个写者或多个读者由冲突检查保证。
// 仅保存声明，实际存在的分片由每一代目录决定。
pub(super) type Owners = BTreeMap<(Key, Option<Shard>), Vec<usize>>;

#[derive(Debug)]
pub(super) struct BatchAccess {
    pub union: Access,
    pub owners: Option<Owners>,
}

impl BatchAccess {
    pub fn new<'a>(union: Access, requests: impl ExactSizeIterator<Item = &'a Access>) -> Self {
        if requests.len() <= 1 || union.all_read || union.is_exclusive() {
            return Self {
                union,
                owners: None,
            };
        }
        let mut owners = Owners::new();
        for (index, access) in requests.enumerate() {
            for (&key, modes) in access.columns() {
                match key {
                    Key::Component(_) => {
                        for shard in Shard::all().filter(|shard| modes.selected & shard.bit() != 0)
                        {
                            owners.entry((key, Some(shard))).or_default().push(index);
                        }
                    }
                    Key::Resource(_) => owners.entry((key, None)).or_default().push(index),
                }
            }
        }
        Self {
            union,
            owners: Some(owners),
        }
    }
}

/// [`System`](crate::ecs_schedule::System) 声明的世界访问权限。
///
/// 该声明同时决定并行阶段的兼容性和系统视图能获取的列。通用 read/write
/// 覆盖同类型的组件和资源。精确声明可以让这两个存储独立运行。
///
/// ```
/// use xihe_ecs_agent::ecs_schedule::Access;
///
/// #[derive(Default)]
/// struct Position;
/// #[derive(Default)]
/// struct Velocity;
///
/// let physics = Access::read::<Velocity>().and_write::<Position>();
/// let render = Access::read::<Position>();
/// assert!(physics.conflicts(&render));
/// assert!(!render.conflicts(&Access::read::<Velocity>()));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    // 系统每帧只克隆一个共享声明，构建或覆盖声明时才复制类型集合。
    types: Arc<Types>,
    pub(crate) all_read: bool,
    all_write: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Types {
    tracked: Vec<TypeId>,
    reads: HashSet<TypeId>,
    writes: HashSet<TypeId>,
    columns: BTreeMap<Key, Modes>,
}

// 每个比特对应一个分片。资源和整列声明使用完整掩码。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modes {
    pub(crate) selected: u16,
    pub(crate) written: u16,
}

impl Modes {
    fn merge(&mut self, other: Self) {
        self.selected |= other.selected;
        self.written |= other.written;
    }

    fn overlaps(self, other: Self) -> bool {
        self.written & other.selected != 0 || other.written & self.selected != 0
    }

    pub(crate) fn mode(self, shard: Shard) -> Option<bool> {
        (self.selected & shard.bit() != 0).then_some(self.written & shard.bit() != 0)
    }
}

impl Access {
    /// 不触碰任何东西，因此永不冲突。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 仅读取 T 组件列。
    pub fn read_component<T: 'static>() -> Self {
        Self::empty().and_read_component::<T>()
    }

    /// 写入 T 组件列。
    pub fn write_component<T: 'static>() -> Self {
        Self::empty().and_write_component::<T>()
    }

    /// 仅读取 T 资源。
    pub fn read_resource<T: 'static>() -> Self {
        Self::empty().and_read_resource::<T>()
    }

    /// 写入 T 资源。
    pub fn write_resource<T: 'static>() -> Self {
        Self::empty().and_write_resource::<T>()
    }

    pub(crate) fn columns(&self) -> &BTreeMap<Key, Modes> {
        &self.types.columns
    }

    pub(crate) fn declares_resource_write<T: 'static>(&self) -> bool {
        self.columns()
            .get(&Key::Resource(TypeId::of::<T>()))
            .is_some_and(|modes| modes.written != 0)
    }

    fn add(self, key: Key, write: bool) -> Self {
        self.select(key, u16::MAX, write)
    }

    pub(super) fn select(mut self, key: Key, mask: u16, write: bool) -> Self {
        let types = Arc::make_mut(&mut self.types);
        let (Key::Component(id) | Key::Resource(id)) = key;
        if write {
            types.writes.insert(id);
        } else {
            types.reads.insert(id);
        }
        types.columns.entry(key).or_default().merge(Modes {
            selected: mask,
            written: if write { mask } else { 0 },
        });
        self
    }

    // 在不改变资源权限的情况下，将显式声明的组件限制在实体所属分片。
    pub(crate) fn on_shard(&self, shard: Shard) -> Self {
        debug_assert!(!self.all_read && !self.all_write);
        let mut access = self.clone();
        for (key, modes) in &mut Arc::make_mut(&mut access.types).columns {
            if matches!(key, Key::Component(_)) {
                modes.selected &= shard.bit();
                modes.written &= shard.bit();
            }
        }
        access
    }

    // 版本订阅用于运行时的整列索引。在移交分片的同一临界区内取得令牌。
    pub(crate) fn tracked_component<T: 'static>() -> Self {
        Self::empty().and_tracked_component::<T>()
    }

    pub(crate) fn and_tracked_component<T: 'static>(self) -> Self {
        let mut access = self.and_read_component::<T>();
        Arc::make_mut(&mut access.types)
            .tracked
            .push(TypeId::of::<T>());
        access
    }

    pub(super) fn tracks(&self, id: TypeId) -> bool {
        self.types.tracked.contains(&id)
    }

    /// 读取一个分片中的 T 组件。
    pub fn read_shard<T: 'static>(shard: Shard) -> Self {
        Self::empty().and_read_shard::<T>(shard)
    }

    /// 修改一个分片中的 T 组件。
    pub fn write_shard<T: 'static>(shard: Shard) -> Self {
        Self::empty().and_write_shard::<T>(shard)
    }

    /// 再读取一个组件分片。
    pub fn and_read_shard<T: 'static>(self, shard: Shard) -> Self {
        self.select(Key::Component(TypeId::of::<T>()), shard.bit(), false)
    }

    /// 再修改一个组件分片。
    pub fn and_write_shard<T: 'static>(self, shard: Shard) -> Self {
        self.select(Key::Component(TypeId::of::<T>()), shard.bit(), true)
    }

    /// 添加一个组件列的共享访问。
    pub fn and_read_component<T: 'static>(self) -> Self {
        self.add(Key::Component(TypeId::of::<T>()), false)
    }

    /// 添加一个组件列的独占访问。
    pub fn and_write_component<T: 'static>(self) -> Self {
        self.add(Key::Component(TypeId::of::<T>()), true)
    }

    /// 添加一个资源的共享访问。
    pub fn and_read_resource<T: 'static>(self) -> Self {
        self.add(Key::Resource(TypeId::of::<T>()), false)
    }

    /// 添加一个资源的独占访问。
    pub fn and_write_resource<T: 'static>(self) -> Self {
        self.add(Key::Resource(TypeId::of::<T>()), true)
    }

    /// 恰好读取一个组件或资源类型。
    pub fn read<T: 'static>() -> Self {
        Self::empty().and_read::<T>()
    }

    /// 恰好写入一个组件或资源类型。
    pub fn write<T: 'static>() -> Self {
        Self::empty().and_write::<T>()
    }

    /// 读取世界的未知部分：仅与其他读者兼容。
    pub fn read_only() -> Self {
        Self {
            all_read: true,
            ..Self::empty()
        }
    }

    /// 可写入任何东西。这是未声明访问权限的系统的默认值，
    /// 因此忘记声明会损失并行度，但绝不会损失正确性。
    pub fn exclusive() -> Self {
        Self {
            all_write: true,
            ..Self::empty()
        }
    }

    /// 添加对 `T` 的读取。
    pub fn and_read<T: 'static>(self) -> Self {
        self.and_read_component::<T>().and_read_resource::<T>()
    }

    /// 添加对 `T` 的写入。
    pub fn and_write<T: 'static>(self) -> Self {
        self.and_write_component::<T>().and_write_resource::<T>()
    }

    /// 将 `other` 加入此声明。
    pub fn merged(mut self, other: &Self) -> Self {
        let types = Arc::make_mut(&mut self.types);
        types.reads.extend(other.reads());
        types.writes.extend(other.writes());
        for (&key, &write) in other.columns() {
            types.columns.entry(key).or_default().merge(write);
        }
        self.all_read |= other.all_read;
        self.all_write |= other.all_write;
        self
    }

    pub(crate) fn modes(&self, key: Key) -> Modes {
        let mut modes = self.columns().get(&key).copied().unwrap_or_default();
        if self.all_read || self.all_write {
            modes.selected = u16::MAX;
        }
        if self.all_write {
            modes.written = u16::MAX;
        }
        modes
    }

    /// 没有访问任何东西时为 `true`。
    #[inline]
    pub fn is_empty(&self) -> bool {
        !self.all_read && !self.all_write && self.columns().is_empty()
    }

    /// 系统可写入任何东西时为 `true`。
    #[inline]
    pub fn is_exclusive(&self) -> bool {
        self.all_write
    }

    /// 声明的读集合。
    #[inline]
    pub fn reads(&self) -> &HashSet<TypeId> {
        &self.types.reads
    }

    /// 声明的写集合。
    #[inline]
    pub fn writes(&self) -> &HashSet<TypeId> {
        &self.types.writes
    }

    /// 两个声明不能同时运行时为 `true`。
    pub fn conflicts(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        if self.all_write || other.all_write {
            return true;
        }
        (self.all_read && !other.writes().is_empty())
            || (other.all_read && !self.writes().is_empty())
            || self.columns().iter().any(|(key, write)| {
                other
                    .columns()
                    .get(key)
                    .is_some_and(|other| write.overlaps(*other))
            })
    }

    /// 两个声明可共享一个并行阶段时为 `true`。
    #[inline]
    pub fn compatible(&self, other: &Self) -> bool {
        !self.conflicts(other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct A;
    struct B;
    struct C;

    #[test]
    fn empty_never_conflicts() {
        assert!(!Access::empty().conflicts(&Access::exclusive()));
        assert!(!Access::empty().conflicts(&Access::read::<A>()));
    }

    #[test]
    fn exclusive_conflicts_with_everything_used() {
        assert!(Access::exclusive().conflicts(&Access::read::<A>()));
        assert!(Access::exclusive().conflicts(&Access::write::<A>()));
        assert!(Access::read_only().conflicts(&Access::exclusive()));
    }

    #[test]
    fn read_write_pairs() {
        assert!(Access::write::<A>().conflicts(&Access::write::<A>()));
        assert!(Access::write::<A>().conflicts(&Access::read::<A>()));
        assert!(!Access::write::<A>().conflicts(&Access::read::<B>()));
        assert!(!Access::read::<A>().conflicts(&Access::read::<B>()));
        assert!(!Access::read::<A>().conflicts(&Access::read::<A>()));
    }

    #[test]
    fn unspecified_reader_blocks_writers() {
        assert!(Access::read_only().conflicts(&Access::write::<A>()));
        assert!(!Access::read_only().conflicts(&Access::read_only()));
        assert!(!Access::read_only().conflicts(&Access::read::<A>()));
    }

    #[test]
    fn merging_accumulates() {
        let merged = Access::read::<A>().merged(&Access::write::<B>());
        assert!(merged.conflicts(&Access::read::<B>()));
        assert!(!merged.conflicts(&Access::read::<C>()));
        assert_eq!(merged.reads().len(), 1);
        assert_eq!(merged.writes().len(), 1);
        assert!(!Access::read::<C>().merged(&Access::empty()).is_empty());
        let _ = TypeId::of::<C>();
    }
}
