//! 已知目标的结构命令只移交目标分片。发布时复用其他列，旧视图保留原实体索引。
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub(in crate::ecs_schedule) enum Commit {
    Applied(std::thread::Result<usize>),
    Busy(Access),
    Full,
}

impl Layout {
    pub(in crate::ecs_schedule) fn last_generation(&self) -> bool {
        Arc::strong_count(&self.next) == 1
    }

    // 仅由已撤回发布的持有者调用。现有视图可以继续使用未改变的槽位。
    pub(in crate::ecs_schedule) fn successor(frame: &mut Arc<Self>) -> &mut Self {
        frame.retired.store(true, Ordering::Release);
        let layout = Arc::make_mut(frame);
        layout.retired.store(false, Ordering::Release);
        layout
    }

    fn targets(&self, pending: &[crate::ecs_schedule::Command]) -> Option<(Access, bool)> {
        let mut access = Access::empty();
        let mut entities = false;
        let mut upcoming = Some(self.entities.upcoming_slots());
        for cmd in pending {
            match &cmd.target {
                Target::Component(id, shard) => {
                    access = access.select(Key::Component(*id), shard.bit(), true);
                }
                Target::Spawn(Some(ids), true) => {
                    entities = true;
                    // 本批已有释放操作时，复用位置取决于其是否成功，保守覆盖该类型。
                    let mask = upcoming
                        .as_mut()
                        .and_then(Iterator::next)
                        .map_or(u16::MAX, |index| Shard::for_slot(index).bit());
                    for &id in ids {
                        access = access.select(Key::Component(id), mask, true);
                    }
                }
                Target::Despawn(entity) => {
                    entities = true;
                    upcoming = None;
                    for (&key, lane) in &self.lanes {
                        if let Lane::Component(order, _) = lane.as_ref()
                            && order.contains(*entity)
                        {
                            access = access.select(key, Shard::of(*entity).bit(), true);
                        }
                    }
                }
                Target::Opaque | Target::Spawn(..) => return None,
            }
        }

        Some((access, entities))
    }

    pub(in crate::ecs_schedule) fn try_commit(
        frame: &mut Arc<Self>,
        queue: &CommandQueue,
    ) -> Commit {
        let Some(mut pending) = queue.try_batch() else {
            return Commit::Full;
        };
        let Some((access, entities)) = frame.targets(&pending) else {
            return Commit::Full;
        };
        // 只尝试一次，遇到排队中的访问不能插队。此时仍由调用方持有整个批次。
        let mut parts = BTreeMap::new();
        {
            let Some(mut slots) = frame.select(&access, true) else {
                return Commit::Busy(access);
            };
            if !slots.iter().all(|slot| slot.available(u64::MAX)) {
                return Commit::Busy(access);
            }
            frame.retired.store(true, Ordering::Release);
            for selected in &mut slots {
                let Held::Component(id, shard, _, slot) = &mut selected.held else {
                    unreachable!()
                };
                let value = Arc::into_inner(slot.value.take().unwrap()).expect("sole writer");
                parts
                    .entry(*id)
                    .or_insert_with(BTreeMap::new)
                    .insert(*shard, Column::Local(value));
            }
        }
        let commands = std::mem::take(&mut *pending);
        drop(pending);
        let layout = Self::successor(frame);
        let mut world = World::new();
        if entities {
            world.entities = std::mem::take(&mut layout.entities);
            Arc::make_mut(&mut world.entities);
        } else {
            world.entities = layout.entities.clone();
        }
        for &key in access.columns().keys() {
            let Key::Component(id) = key else {
                unreachable!()
            };
            if let Some(lane) = layout.lanes.get_mut(&key) {
                let Lane::Component(order, _) = Arc::make_mut(lane) else {
                    unreachable!()
                };
                world.storages.projections.insert(
                    id,
                    Projection {
                        revisions: None,
                        order: std::mem::take(order),
                        writable: true,
                        parts: parts.remove(&id).unwrap_or_default(),
                    },
                );
            }
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            let count = commands.len();
            for command in commands {
                command.apply(&mut world);
            }
            count
        }));
        if entities {
            layout.entities = world.entities;
        }
        for (id, projection) in world.storages.projections {
            let lane = layout.lanes.get_mut(&Key::Component(id)).unwrap();
            let Lane::Component(order, slots) = Arc::make_mut(lane) else {
                unreachable!()
            };
            *order = projection.order;
            for (shard, column) in projection.parts {
                slots.insert(shard, cell(column.into_local()));
            }
        }
        for (id, column) in world.storages.map {
            let (order, pieces) = column.split();
            let slots = pieces
                .into_iter()
                .map(|(shard, part)| (shard, cell(part)))
                .collect();
            layout
                .lanes
                .insert(Key::Component(id), Arc::new(Lane::Component(order, slots)));
        }
        for (&key, modes) in access.columns() {
            if let Key::Component(id) = key {
                layout.edited(WorldEdit::Component(id, modes.written));
            }
        }
        Commit::Applied(result)
    }
}
