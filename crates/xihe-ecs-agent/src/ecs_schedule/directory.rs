//! 在批次边界转移数据所有权。执行计算时没有目录锁或列锁。
//! 所有在外的列都持有结构读守卫，结构变更只能在最后一个视图归还后发生。
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{Notify, OwnedRwLockReadGuard};

use super::access::{Access, Key, Modes};
use super::world::WorldView;
use crate::ecs_core::column::Column;
use crate::ecs_core::partition::{Part, Projection};
use crate::ecs_core::resources::Value;
use crate::ecs_core::{Entities, Resource, Shard, SparseSet, World};

// 写者取走唯一的 Arc，读者只克隆共享引用。所有引用都由目录发放和归还。
struct Slot<T>(Option<Arc<T>>);

impl<T> Slot<T> {
    fn new(value: T) -> Self {
        Self(Some(Arc::new(value)))
    }

    fn available(&self, write: bool) -> bool {
        self.0
            .as_ref()
            .is_some_and(|value| !write || Arc::strong_count(value) == 1)
    }

    fn lend(&mut self, write: bool) -> Column<T> {
        if write {
            Column::Write(self.0.take().expect("available writer"))
        } else {
            Column::Read(self.0.as_ref().expect("available reader").clone())
        }
    }

    fn restore(&mut self, column: Column<T>) {
        if let Column::Write(value) = column {
            debug_assert!(self.0.is_none());
            self.0 = Some(value);
        }
    }

    fn into_local(self) -> T {
        Arc::into_inner(self.0.expect("writer outstanding")).expect("reader outstanding")
    }
}

enum Lane {
    Component(Arc<SparseSet<()>>, BTreeMap<Shard, Slot<Part>>),
    Resource(&'static str, Slot<Value>),
}

impl Lane {
    fn available(&self, modes: Modes) -> bool {
        match self {
            Self::Component(_, parts) => parts
                .iter()
                .all(|(&shard, slot)| modes.mode(shard).is_none_or(|write| slot.available(write))),
            Self::Resource(_, slot) => slot.available(modes.written != 0),
        }
    }

    fn lend(&mut self, key: Key, modes: Modes, world: &mut World) {
        match (key, self) {
            (Key::Component(id), Self::Component(order, slots)) => {
                let parts: BTreeMap<_, _> = slots
                    .iter_mut()
                    .filter_map(|(&shard, slot)| {
                        modes.mode(shard).map(|write| (shard, slot.lend(write)))
                    })
                    .collect();
                if !parts.is_empty() {
                    world.storages.projections.insert(
                        id,
                        Projection {
                            order: order.clone(),
                            writable: modes.written != 0,
                            parts,
                        },
                    );
                }
            }
            (Key::Resource(id), Self::Resource(name, slot)) => {
                world.resources.names.insert(id, name);
                world
                    .resources
                    .map
                    .insert(id, slot.lend(modes.written != 0));
            }
            _ => unreachable!("invalid column key"),
        }
    }
}

#[derive(Default)]
struct Directory {
    lanes: BTreeMap<Key, Lane>,
    // 后来的请求只需排在与之冲突的请求之后，独立分片仍可立即向前推进。
    waiting: BTreeMap<u64, Access>,
    next: u64,
}

impl Directory {
    fn available(&self, access: &Access, ticket: Option<u64>) -> bool {
        let mut earlier = self.waiting.range(..ticket.unwrap_or(self.next));
        if earlier.any(|(_, pending)| pending.conflicts(access)) {
            return false;
        }
        if access.all_read || access.is_exclusive() {
            self.lanes
                .iter()
                .all(|(&key, lane)| lane.available(access.modes(key)))
        } else {
            access
                .columns()
                .iter()
                .all(|(key, &mode)| self.lanes.get(key).is_none_or(|lane| lane.available(mode)))
        }
    }

    fn lend(&mut self, access: &Access, world: &mut World) {
        if access.all_read || access.is_exclusive() {
            for (&key, lane) in &mut self.lanes {
                lane.lend(key, access.modes(key), world);
            }
        } else {
            for (&key, &mode) in access.columns() {
                if let Some(lane) = self.lanes.get_mut(&key) {
                    lane.lend(key, mode, world);
                }
            }
        }
    }

    fn restore(&mut self, world: &mut World) {
        for (id, projection) in world.storages.projections.drain() {
            let Some(Lane::Component(_, parts)) = self.lanes.get_mut(&Key::Component(id)) else {
                unreachable!()
            };
            for (shard, column) in projection.parts {
                parts.get_mut(&shard).unwrap().restore(column);
            }
        }
        for (id, column) in world.resources.map.drain() {
            let Some(Lane::Resource(_, slot)) = self.lanes.get_mut(&Key::Resource(id)) else {
                unreachable!()
            };
            slot.restore(column);
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    entities: Arc<Entities>,
    #[cfg(feature = "persist")]
    checkpoint: crate::effects::Binding,
    directory: Mutex<Directory>,
    changed: Notify,
}

impl From<World> for Layout {
    fn from(world: World) -> Self {
        let mut directory = Directory::default();
        for (id, column) in world.storages.map {
            let (order, pieces) = column.split();
            let parts = pieces
                .into_iter()
                .map(|(key, part)| (key, Slot::new(part)))
                .collect();
            directory
                .lanes
                .insert(Key::Component(id), Lane::Component(order, parts));
        }
        for (id, projection) in world.storages.projections {
            let parts = projection
                .parts
                .into_iter()
                .map(|(shard, column)| (shard, Slot::new(column.into_local())))
                .collect();
            directory
                .lanes
                .insert(Key::Component(id), Lane::Component(projection.order, parts));
        }
        for (id, column) in world.resources.map {
            directory.lanes.insert(
                Key::Resource(id),
                Lane::Resource(world.resources.names[&id], Slot::new(column.into_local())),
            );
        }
        Self {
            entities: world.entities,
            #[cfg(feature = "persist")]
            checkpoint: world.checkpoint,
            directory: Mutex::new(directory),
            changed: Notify::new(),
        }
    }
}

impl Layout {
    fn lock(&self) -> MutexGuard<'_, Directory> {
        self.directory.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn view_world(&self) -> World {
        World::with_entities(
            self.entities.clone(),
            #[cfg(feature = "persist")]
            self.checkpoint.clone(),
        )
    }

    pub(super) fn take_world(&mut self) -> World {
        let mut world = World::with_entities(
            std::mem::take(&mut self.entities),
            #[cfg(feature = "persist")]
            std::mem::take(&mut self.checkpoint),
        );
        let directory = self.directory.get_mut().unwrap_or_else(|e| e.into_inner());
        for (key, lane) in std::mem::take(&mut directory.lanes) {
            match (key, lane) {
                (Key::Component(id), Lane::Component(order, slots)) => {
                    let parts = slots
                        .into_iter()
                        .map(|(key, slot)| (key, Column::Local(slot.into_local())))
                        .collect();
                    world.storages.projections.insert(
                        id,
                        Projection {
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
                        .insert(id, Column::Local(slot.into_local()));
                }
                _ => unreachable!("invalid column key"),
            }
        }
        world
    }

    pub(super) fn register<T: Resource>(&mut self, init: impl FnOnce() -> T) -> bool {
        let directory = self.directory.get_mut().unwrap_or_else(|e| e.into_inner());
        let entry = directory
            .lanes
            .entry(Key::Resource(std::any::TypeId::of::<T>()));
        if let std::collections::btree_map::Entry::Vacant(entry) = entry {
            entry.insert(Lane::Resource(
                std::any::type_name::<T>(),
                Slot::new(Box::new(init())),
            ));
            true
        } else {
            false
        }
    }

    pub(super) fn restore(&self, world: &mut World) {
        let wake = {
            let mut directory = self.lock();
            directory.restore(world);
            !directory.waiting.is_empty()
        };
        if wake {
            self.changed.notify_waiters();
        }
    }

    pub(super) fn try_read(layout: OwnedRwLockReadGuard<Self>) -> Option<WorldView> {
        let access = Access::read_only();
        let mut world = layout.view_world();
        {
            let mut directory = layout.directory.try_lock().ok()?;
            if !directory.available(&access, None) {
                return None;
            }
            directory.lend(&access, &mut world);
        }
        Some(WorldView {
            world,
            layout: Arc::new(layout),
        })
    }

    // 先检查整个批次再移交，等待时不占用任何组件。批内冲突在调度器构建阶段排除。
    pub(super) async fn borrow(
        layout: OwnedRwLockReadGuard<Self>,
        requests: &[&Access],
        union: &Access,
    ) -> Vec<WorldView> {
        let layout = Arc::new(layout);
        let mut ticket = Ticket {
            layout: &layout,
            id: None,
        };
        loop {
            let changed = layout.changed.notified();
            {
                let mut directory = layout.lock();
                if directory.available(union, ticket.id) {
                    if let Some(id) = ticket.id.take() {
                        directory.waiting.remove(&id);
                    }
                    return requests
                        .iter()
                        .map(|request| {
                            let mut world = layout.view_world();
                            directory.lend(request, &mut world);
                            WorldView {
                                world,
                                layout: layout.clone(),
                            }
                        })
                        .collect();
                }
                if ticket.id.is_none() {
                    let id = directory.next;
                    directory.next += 1;
                    directory.waiting.insert(id, union.clone());
                    ticket.id = Some(id);
                }
            }
            changed.await;
        }
    }
}

struct Ticket<'a> {
    layout: &'a Layout,
    id: Option<u64>,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.layout.lock().waiting.remove(&id);
            self.layout.changed.notify_waiters();
        }
    }
}
