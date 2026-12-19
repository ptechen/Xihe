//! 运行阶段固定列目录。每个实际存在的组件分片和资源独立移交所有权，
//! 批次按列键、分片号依次锁定所选槽位，执行和异步等待期间不持有槽位锁。
use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::command::{CommandQueue, Target};
use super::publication::FrameRef;

#[path = "incremental.rs"]
mod incremental;
pub(super) use incremental::Commit;
use tokio::sync::Notify;

use super::access::{Access, Key, Modes, Owners};
use super::world::{WorldEdit, WorldView};
use crate::ecs_core::column::Column;
use crate::ecs_core::partition::{Part, Projection};
use crate::ecs_core::resources::Value;
use crate::ecs_core::{Entities, Resource, Shard, SparseSet, World};

// 同一请求在所有目标槽位登记同一个票号，避免两个多列请求互相排在对方之后。
struct Waiter {
    write: bool,
    ready: Arc<Notify>,
}

struct Slot<T> {
    value: Option<Arc<T>>,
    observed: Option<Arc<()>>,
    waiting: BTreeMap<u64, Waiter>,
}

type Cell<T> = Arc<Mutex<Slot<T>>>;

fn cell<T>(value: T) -> Cell<T> {
    Arc::new(Mutex::new(Slot {
        value: Some(Arc::new(value)),
        observed: None,
        waiting: BTreeMap::new(),
    }))
}

fn lock<T>(cell: &Cell<T>, nonblocking: bool) -> Option<MutexGuard<'_, Slot<T>>> {
    if nonblocking {
        cell.try_lock().ok()
    } else {
        Some(cell.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn into_local<T>(cell: Cell<T>) -> T {
    let slot = Arc::into_inner(cell)
        .expect("retired slot still borrowed")
        .into_inner()
        .unwrap_or_else(|e| e.into_inner());
    Arc::into_inner(slot.value.expect("writer outstanding")).expect("reader outstanding")
}

impl<T> Slot<T> {
    fn available(&self, write: bool, ticket: u64) -> bool {
        self.value
            .as_ref()
            .is_some_and(|value| !write || Arc::strong_count(value) == 1)
            && (self.waiting.is_empty()
                || !self
                    .waiting
                    .range(..ticket)
                    .any(|(_, earlier)| write || earlier.write))
    }

    fn lend(&mut self, write: bool) -> Column<T> {
        if write {
            self.observed = None;
            Column::Write(self.value.take().expect("available writer"))
        } else {
            Column::Read(self.value.as_ref().expect("available reader").clone())
        }
    }

    fn restore(&mut self, column: Column<T>) {
        match column {
            Column::Read(value) => {
                drop(value);
                // 读者只可能阻塞写者，等最后一个读者归还后再通知。
                if self
                    .value
                    .as_ref()
                    .is_some_and(|v| Arc::strong_count(v) != 1)
                {
                    return;
                }
            }
            Column::Write(value) => {
                debug_assert!(self.value.is_none());
                self.value = Some(value);
            }
            Column::Local(_) => unreachable!("borrowed column"),
        }
        self.wake();
    }

    // 唤醒队首的写者或连续读者。notify_one 会保留尚未来得及等待的通知。
    fn wake(&self) {
        if self.waiting.is_empty() {
            return;
        }
        let Some(value) = &self.value else { return };
        for (index, waiter) in self.waiting.values().enumerate() {
            if waiter.write {
                if index == 0 && Arc::strong_count(value) == 1 {
                    waiter.ready.notify_one();
                }
                break;
            }
            waiter.ready.notify_one();
        }
    }

    fn cancel(&mut self, id: u64) {
        self.waiting.remove(&id);
        self.wake();
    }
}

#[derive(Clone)]
enum Lane {
    Component(Arc<SparseSet<()>>, BTreeMap<Shard, Cell<Part>>),
    Resource(&'static str, Cell<Value>),
}

enum Held<'a> {
    Component(
        TypeId,
        Shard,
        &'a Arc<SparseSet<()>>,
        MutexGuard<'a, Slot<Part>>,
    ),
    Resource(TypeId, &'static str, MutexGuard<'a, Slot<Value>>),
}

struct Selected<'a> {
    write: bool,
    held: Held<'a>,
}

impl Selected<'_> {
    fn address(&self) -> (Key, Option<Shard>) {
        match &self.held {
            Held::Component(id, shard, ..) => (Key::Component(*id), Some(*shard)),
            Held::Resource(id, ..) => (Key::Resource(*id), None),
        }
    }

    fn available(&self, ticket: u64) -> bool {
        match &self.held {
            Held::Component(_, _, _, slot) => slot.available(self.write, ticket),
            Held::Resource(_, _, slot) => slot.available(self.write, ticket),
        }
    }

    fn waiting(&mut self) -> &mut BTreeMap<u64, Waiter> {
        match &mut self.held {
            Held::Component(_, _, _, slot) => &mut slot.waiting,
            Held::Resource(_, _, slot) => &mut slot.waiting,
        }
    }

    fn cancel(&mut self, id: u64) {
        match &mut self.held {
            Held::Component(_, _, _, slot) => slot.cancel(id),
            Held::Resource(_, _, slot) => slot.cancel(id),
        }
    }

    fn lend(&mut self, access: &Access, world: &mut World) {
        match &mut self.held {
            Held::Component(id, shard, order, slot) => {
                let modes = access.modes(Key::Component(*id));
                if let Some(write) = modes.mode(*shard) {
                    let projection =
                        world
                            .storages
                            .projections
                            .entry(*id)
                            .or_insert_with(|| Projection {
                                order: Arc::clone(order),
                                writable: modes.written != 0,
                                parts: BTreeMap::new(),
                                revisions: None,
                            });
                    if access.tracks(*id) {
                        // 先记录借出前的令牌。lend(write) 将让下一位订阅者看见变化。
                        let revisions = projection.revisions.get_or_insert_with(Default::default);
                        let token = slot.observed.get_or_insert_with(|| Arc::new(()));
                        revisions[shard.index()] = Some(token.clone());
                    }
                    projection.parts.insert(*shard, slot.lend(write));
                }
            }
            Held::Resource(id, name, slot) => {
                let modes = access.modes(Key::Resource(*id));
                if modes.selected != 0 {
                    world.resources.names.insert(*id, name);
                    world
                        .resources
                        .map
                        .insert(*id, slot.lend(modes.written != 0));
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    entities: Arc<Entities>,
    #[cfg(feature = "persist")]
    checkpoint: crate::effects::Binding,
    lanes: BTreeMap<Key, Arc<Lane>>,
    // 同一发布序列共享票号。完整回收还需等待所有旧代释放共享的列。
    next: Arc<AtomicU64>,
    retired: AtomicBool,
    pub(super) edits: Arc<std::sync::OnceLock<tokio::sync::broadcast::Sender<WorldEdit>>>,
}

impl Clone for Layout {
    fn clone(&self) -> Self {
        Self {
            entities: self.entities.clone(),
            #[cfg(feature = "persist")]
            checkpoint: self.checkpoint.clone(),
            lanes: self.lanes.clone(),
            next: self.next.clone(),
            retired: AtomicBool::new(false),
            edits: self.edits.clone(),
        }
    }
}

impl From<World> for Layout {
    fn from(world: World) -> Self {
        let mut lanes = BTreeMap::new();
        for (id, column) in world.storages.map {
            let (order, pieces) = column.split();
            let parts = pieces
                .into_iter()
                .map(|(key, part)| (key, cell(part)))
                .collect();
            lanes.insert(Key::Component(id), Arc::new(Lane::Component(order, parts)));
        }
        for (id, projection) in world.storages.projections {
            let parts = projection
                .parts
                .into_iter()
                .map(|(shard, column)| (shard, cell(column.into_local())))
                .collect();
            lanes.insert(
                Key::Component(id),
                Arc::new(Lane::Component(projection.order, parts)),
            );
        }
        for (id, column) in world.resources.map {
            lanes.insert(
                Key::Resource(id),
                Arc::new(Lane::Resource(
                    world.resources.names[&id],
                    cell(column.into_local()),
                )),
            );
        }
        Self {
            entities: world.entities,
            #[cfg(feature = "persist")]
            checkpoint: world.checkpoint,
            lanes,
            next: Arc::default(),
            retired: AtomicBool::new(false),
            edits: Default::default(),
        }
    }
}

impl Layout {
    pub(super) fn edited(&self, edit: WorldEdit) {
        if let Some(tx) = self.edits.get() {
            let _ = tx.send(edit);
        }
    }

    fn view_world(&self, _access: &Access) -> World {
        let world = World::with_entities(
            self.entities.clone(),
            #[cfg(feature = "persist")]
            self.checkpoint.clone(),
        );
        #[cfg(feature = "persist")]
        let world = World {
            partial_view: !_access.all_read && !_access.is_exclusive(),
            ..world
        };
        world
    }

    pub(super) fn take_world(&mut self) -> World {
        let mut world = World::with_entities(
            std::mem::take(&mut self.entities),
            #[cfg(feature = "persist")]
            std::mem::take(&mut self.checkpoint),
        );
        for (key, lane) in std::mem::take(&mut self.lanes) {
            match (
                key,
                Arc::into_inner(lane).expect("retired lane still borrowed"),
            ) {
                (Key::Component(id), Lane::Component(order, slots)) => {
                    let parts = slots
                        .into_iter()
                        .map(|(key, slot)| (key, Column::Local(into_local(slot))))
                        .collect();
                    world.storages.projections.insert(
                        id,
                        Projection {
                            revisions: None,
                            order,
                            parts,
                            writable: true,
                        },
                    );
                }
                (Key::Resource(id), Lane::Resource(name, slot)) => {
                    world.resources.names.insert(id, name);
                    world
                        .resources
                        .map
                        .insert(id, Column::Local(into_local(slot)));
                }
                _ => unreachable!("invalid column key"),
            }
        }
        world
    }

    pub(super) fn register<T: Resource>(&mut self, init: impl FnOnce() -> T) -> bool {
        let entry = self.lanes.entry(Key::Resource(TypeId::of::<T>()));
        if let std::collections::btree_map::Entry::Vacant(entry) = entry {
            entry.insert(Arc::new(Lane::Resource(
                std::any::type_name::<T>(),
                cell(Box::new(init())),
            )));
            self.edited(WorldEdit::Resource(TypeId::of::<T>()));
            true
        } else {
            false
        }
    }

    pub(super) fn restore(&self, world: &mut World) {
        for (id, projection) in world.storages.projections.drain() {
            let Lane::Component(_, parts) = &*self.lanes[&Key::Component(id)] else {
                unreachable!()
            };
            for (shard, column) in projection.parts {
                lock(&parts[&shard], false).unwrap().restore(column);
            }
        }
        for (id, column) in world.resources.map.drain() {
            let Lane::Resource(_, slot) = &*self.lanes[&Key::Resource(id)] else {
                unreachable!()
            };
            lock(slot, false).unwrap().restore(column);
        }
    }

    fn select<'a>(&'a self, access: &Access, nonblocking: bool) -> Option<Vec<Selected<'a>>> {
        let mut selected = Vec::with_capacity(access.columns().len());
        let mut visit = |key, lane: &'a Lane, modes: Modes| {
            match (key, lane) {
                (Key::Component(id), Lane::Component(order, parts)) => {
                    if let Some(shard) = Shard::single(modes.selected) {
                        if let Some(slot) = parts.get(&shard) {
                            selected.push(Selected {
                                write: modes.written != 0,
                                held: Held::Component(id, shard, order, lock(slot, nonblocking)?),
                            });
                        }
                        return Some(());
                    }
                    for (&shard, slot) in parts {
                        if let Some(write) = modes.mode(shard) {
                            selected.push(Selected {
                                write,
                                held: Held::Component(id, shard, order, lock(slot, nonblocking)?),
                            });
                        }
                    }
                }
                (Key::Resource(id), Lane::Resource(name, slot)) => {
                    selected.push(Selected {
                        write: modes.written != 0,
                        held: Held::Resource(id, name, lock(slot, nonblocking)?),
                    });
                }
                _ => unreachable!("invalid column key"),
            }
            Some(())
        };
        if access.all_read || access.is_exclusive() {
            for (&key, lane) in &self.lanes {
                visit(key, lane, access.modes(key))?;
            }
        } else {
            for (&key, &modes) in access.columns() {
                if let Some(lane) = self.lanes.get(&key) {
                    visit(key, lane, modes)?;
                }
            }
        }
        Some(selected)
    }

    pub(super) fn try_read(layout: FrameRef) -> Option<WorldView> {
        let access = Access::read_only();
        let mut world = layout.view_world(&access);
        let mut slots = layout.select(&access, true)?;
        if layout.retired.load(Ordering::Acquire)
            || !slots.iter().all(|slot| slot.available(u64::MAX))
        {
            return None;
        }
        for slot in &mut slots {
            slot.lend(&access, &mut world);
        }
        drop(slots);
        Some(WorldView { world, layout })
    }

    pub(super) async fn borrow(
        layout: FrameRef,
        requests: &[&Access],
        union: &Access,
        owners: Option<&Owners>,
    ) -> Option<Vec<WorldView>> {
        let mut views: Vec<_> = requests
            .iter()
            .map(|access| WorldView {
                world: layout.view_world(access),
                layout: layout.clone(),
            })
            .collect();
        let mut ticket = Ticket {
            layout: &layout,
            access: union,
            queued: None,
        };
        loop {
            {
                let mut slots = layout.select(union, false).unwrap();
                // 在锁住目标槽位后核对代号，不能把旧索引与新组件一起借出。
                if layout.retired.load(Ordering::Acquire) {
                    return None;
                }
                let id = ticket.queued.as_ref().map_or(u64::MAX, |(id, _)| *id);
                if slots.iter().all(|slot| slot.available(id)) {
                    if ticket.queued.take().is_some() {
                        for slot in &mut slots {
                            slot.waiting().remove(&id);
                        }
                    }
                    for slot in &mut slots {
                        if let Some(owners) = owners {
                            for &i in &owners[&slot.address()] {
                                slot.lend(requests[i], &mut views[i].world);
                            }
                        } else {
                            for (request, view) in requests.iter().zip(&mut views) {
                                slot.lend(request, &mut view.world);
                            }
                        }
                    }
                    return Some(views);
                }
                if ticket.queued.is_none() {
                    let id = layout.next.fetch_add(1, Ordering::Relaxed);
                    let ready = Arc::new(Notify::new());
                    for slot in &mut slots {
                        let waiter = Waiter {
                            write: slot.write,
                            ready: ready.clone(),
                        };
                        slot.waiting().insert(id, waiter);
                    }
                    ticket.queued = Some((id, ready));
                }
            }
            ticket.queued.as_ref().unwrap().1.notified().await;
        }
    }
}

struct Ticket<'a> {
    layout: &'a Layout,
    access: &'a Access,
    queued: Option<(u64, Arc<Notify>)>,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some((id, _)) = self.queued.take() {
            for mut slot in self.layout.select(self.access, false).unwrap() {
                slot.cancel(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_handoffs_do_not_share_a_directory_lock() {
        let mut world = World::new();
        let a = world.spawn_with((1_u32,));
        let b = world.spawn_with((2_u32,));
        world.insert_resource(3_u32);
        let layout = Layout::from(world);
        let left = Access::write_shard::<u32>(Shard::of(a));
        let right = Access::write_shard::<u32>(Shard::of(b)).and_write_resource::<u32>();
        // 故意停在移交过程的临界区，其他分片和同类型资源仍可独立交接。
        let held = layout.select(&left, false).unwrap();
        assert!(layout.select(&left, true).is_none());
        assert!(
            layout
                .select(&Access::read_component::<u32>(), true)
                .is_none()
        );
        let mut view = layout.view_world(&right);
        for mut slot in layout.select(&right, true).unwrap() {
            slot.lend(&right, &mut view);
        }
        assert_eq!(view.get::<u32>(b), Some(&2));
        assert_eq!(view.resource::<u32>(), Some(&3));
        layout.restore(&mut view);
        drop(held);
        assert!(layout.select(&Access::exclusive(), true).is_some());
    }
}
