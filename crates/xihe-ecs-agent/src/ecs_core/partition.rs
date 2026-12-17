//! 首次移交时拆分组件，后续结构写入复用分片。无数据的稀疏集记录全列稠密顺序。
use super::{Component, Entity, Shard, SparseSet, Storage, column::Column, storage::EntityCursor};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) type Part = Box<dyn Partition>;
pub(crate) type Parts = BTreeMap<Shard, Part>;

pub(crate) trait Partition: Storage {
    fn split(self: Box<Self>) -> (Arc<SparseSet<()>>, Parts);
}

impl<T: Component> Partition for SparseSet<T> {
    fn split(mut self: Box<Self>) -> (Arc<SparseSet<()>>, Parts) {
        let mut order = SparseSet::new();
        let mut pieces = BTreeMap::new();
        for (entity, value) in self.drain() {
            order.insert(entity, ());
            pieces
                .entry(Shard::of(entity))
                .or_insert_with(SparseSet::shard)
                .insert(entity, value);
        }
        // 空列也保留类型和名称。
        if pieces.is_empty() {
            pieces.insert(Shard::all().next().unwrap(), SparseSet::shard());
        }
        let parts = pieces
            .into_iter()
            .map(|(key, set)| (key, Box::new(set) as Part))
            .collect();
        (Arc::new(order), parts)
    }
}

pub(crate) struct Projection {
    pub(crate) revisions: Option<Box<[Option<Arc<()>>; Shard::COUNT]>>,
    pub(crate) order: Arc<SparseSet<()>>,
    pub(crate) writable: bool,
    pub(crate) parts: BTreeMap<Shard, Column<Part>>,
}

impl Projection {
    fn index_mut(&mut self) -> &mut SparseSet<()> {
        Arc::make_mut(&mut self.order)
    }

    pub(crate) fn insert<T: Component>(&mut self, entity: Entity, value: T) -> Option<T> {
        if !self.order.contains(entity) {
            self.index_mut().insert(entity, ());
        }
        self.parts
            .entry(Shard::of(entity))
            .or_insert_with(|| Column::Local(Box::new(SparseSet::<T>::shard())))
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()
            .unwrap()
            .insert(entity, value)
    }

    pub(crate) fn remove<T: Component>(&mut self, entity: Entity) -> Option<T> {
        if !self.order.contains(entity) {
            return None;
        }
        self.index_mut().remove(entity)?;
        self.parts
            .get_mut(&Shard::of(entity))?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()?
            .remove(entity)
    }

    pub(crate) fn remove_entity(&mut self, entity: Entity) {
        if self.order.contains(entity) {
            self.index_mut().remove(entity);
            self.parts
                .get_mut(&Shard::of(entity))
                .expect("indexed shard")
                .remove(entity);
        }
    }

    pub(crate) fn cursor(&self) -> EntityCursor<'_> {
        if self.parts.len() == 1 {
            return self.parts.values().next().unwrap().cursor();
        }
        Box::new(
            self.order
                .entities()
                .filter(|e| self.parts.contains_key(&Shard::of(*e))),
        )
    }

    pub(crate) fn count(&self) -> usize {
        self.parts.values().map(|part| part.len()).sum()
    }

    pub(crate) fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        self.parts
            .get(&Shard::of(entity))?
            .as_any()
            .downcast_ref::<SparseSet<T>>()?
            .get(entity)
    }

    pub(crate) fn get_mut<T: Component>(&mut self, entity: Entity) -> Option<&mut T> {
        self.parts
            .get_mut(&Shard::of(entity))?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()?
            .get_mut(entity)
    }

    pub(crate) fn edit<T: Component>(&mut self, mut f: impl FnMut(Entity, &mut T)) {
        assert!(
            self.writable,
            "write access was not declared for this column"
        );
        if self.parts.len() == 1 {
            let part = self.parts.values_mut().next().unwrap();
            if !part.writable() {
                return;
            }
            for (entity, value) in part
                .as_any_mut()
                .downcast_mut::<SparseSet<T>>()
                .unwrap()
                .iter_mut()
            {
                f(*entity, value);
            }
            return;
        }
        for entity in self.order.clone().entities() {
            if !self
                .parts
                .get(&Shard::of(entity))
                .is_some_and(Column::writable)
            {
                continue;
            }
            if let Some(value) = self.get_mut::<T>(entity) {
                f(entity, value);
            }
        }
    }
}
