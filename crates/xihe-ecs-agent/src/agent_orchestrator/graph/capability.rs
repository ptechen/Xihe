//! 只索引能力提供者。报价、负载和权限在生成计划时从当前视图读取。
use super::*;
use std::{collections::BTreeSet, sync::Arc};

#[derive(Debug, Default)]
pub(super) struct Directory {
    versions: [Option<Arc<()>>; Shard::COUNT],
    cursors: [crate::ecs_core::storage::Cursor; Shard::COUNT],
    by_cap: BTreeMap<String, BTreeSet<Entity>>,
    by_id: HashMap<Entity, Vec<String>>,
    invalid: BTreeSet<(String, Entity)>,
    initialized: bool,
}
impl Clone for Directory {
    // 检查点和另一个世界不能复用源世界的索引。
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Directory {
    fn remove(&mut self, id: Entity) {
        for cap in self.by_id.remove(&id).unwrap_or_default() {
            if let Some(set) = self.by_cap.get_mut(&cap) {
                set.remove(&id);
                if set.is_empty() {
                    self.by_cap.remove(&cap);
                }
            }
            self.invalid.remove(&(cap, id));
        }
    }
    pub(super) fn refresh(&mut self, w: &World, renamed: bool) {
        let tracked = w.tracks_component::<WorkerProfile>();
        let mut full = renamed || !self.initialized || !tracked;
        let mut touched = BTreeSet::new();
        if tracked {
            let mut present = 0;
            let changed = w.changed_shards::<WorkerProfile>(&mut self.versions, |shard, part| {
                present |= shard.bit();
                if let Some(ids) = part.updates(&mut self.cursors[shard.index()]) {
                    touched.extend(ids)
                } else {
                    full = true;
                }
            });
            full |= changed & !present != 0;
        } else {
            self.versions = Default::default();
        }
        if full {
            self.by_cap.clear();
            self.by_id.clear();
            self.invalid.clear();
            touched.clear();
            touched.extend(w.query::<(Entity, &WorkerProfile)>().map(|(id, _)| id));
            self.initialized = true;
        }
        for id in touched {
            self.remove(id);
            if w.get::<ReactAgent>(id).is_none() {
                continue;
            }
            let Some(p) = w.get::<WorkerProfile>(id) else {
                continue;
            };
            for (cap, offer) in &p.offers {
                self.by_cap.entry(cap.clone()).or_default().insert(id);
                if cap.trim().is_empty()
                    || offer.needs.iter().collect::<HashSet<_>>().len() != offer.needs.len()
                {
                    self.invalid.insert((cap.clone(), id));
                }
            }
            self.by_id.insert(id, p.offers.keys().cloned().collect());
        }
    }
    pub(super) fn candidates(
        &self,
        w: &World,
        target: &str,
        allowed: Option<&BTreeSet<String>>,
    ) -> SysResult<BTreeSet<Entity>> {
        let authorized = |cap: &str| allowed.is_none_or(|a| a.contains(cap));
        if self.invalid.iter().any(|(cap, _)| authorized(cap)) {
            return Err(invalid("invalid capability or repeated prerequisite"));
        }
        let mut todo = vec![target.to_owned()];
        let mut seen = HashSet::new();
        let mut ids = BTreeSet::new();
        while let Some(cap) = todo.pop() {
            if !authorized(&cap) || !seen.insert(cap.clone()) {
                continue;
            }
            for &id in self.by_cap.get(&cap).into_iter().flatten() {
                if let Some(offer) = w.get::<WorkerProfile>(id).and_then(|p| p.offers.get(&cap)) {
                    ids.insert(id);
                    todo.extend(offer.needs.iter().cloned());
                }
            }
        }
        Ok(ids)
    }
}

#[tokio::test]
async fn index_tracks_changed_offers_and_ignores_unrelated_workers() {
    let mut world = World::new();
    let add = |w: &mut World, name: &str, needs: &[&str]| {
        w.spawn_with((
            ReactAgent::new(name, ""),
            WorkerProfile::default().offer(name, 1, needs, ""),
        ))
    };
    let a = add(&mut world, "a", &["b"]);
    let b = add(&mut world, "b", &[]);
    let c = add(&mut world, "c", &[]);
    let ctx = SystemContext::new(crate::WorldHandle::new(world));
    let mut index = Directory::default();
    for expected in [BTreeSet::from([a, b]), BTreeSet::from([a, c])] {
        ctx.world
            .with_existing(
                &Access::tracked_component::<WorkerProfile>().and_read_component::<ReactAgent>(),
                |w| {
                    index.refresh(w, false);
                    assert_eq!(index.candidates(w, "a", None).unwrap(), expected);
                },
            )
            .await;
        ctx.world
            .with_existing(&Access::write_component::<WorkerProfile>(), |w| {
                *w.get_mut::<WorkerProfile>(a).unwrap() =
                    WorkerProfile::default().offer("a", 1, &["c"], "");
            })
            .await;
    }
}
