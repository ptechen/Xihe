//! 工作者目录。常驻帧只检查发生写入的分片。结构帧不保留版本令牌。
use crate::{Entity, ReactAgent, Shard, World};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct Names {
    cursors: [crate::ecs_core::storage::Cursor; Shard::COUNT],
    tokens: [Option<Arc<()>>; Shard::COUNT],
    groups: [Vec<(Entity, String)>; Shard::COUNT],
    pub by_name: HashMap<String, Entity>,
    pub duplicates: HashSet<String>,
}
impl Names {
    pub fn refresh(&mut self, world: &World) -> bool {
        if !world.tracks_component::<ReactAgent>() {
            *self = Self::default();
            for (id, a) in world.query::<(Entity, &ReactAgent)>() {
                self.groups[Shard::of(id).index()].push((id, a.name().to_owned()));
            }
        } else {
            let mut dirty = self.tokens.iter().all(Option::is_none);
            if dirty {
                self.groups.iter_mut().for_each(Vec::clear);
            }
            let changed = world.changed_shards::<ReactAgent>(&mut self.tokens, |shard, part| {
                let items = &mut self.groups[shard.index()];
                if let Some(ids) = part.updates(&mut self.cursors[shard.index()]) {
                    for id in ids {
                        if let Some((i, agent)) = part.find(id)
                            && items[i].1 != agent.name()
                        {
                            items[i].1 = agent.name().to_owned();
                            dirty = true;
                        }
                    }
                } else {
                    *items = part
                        .iter()
                        .map(|(id, a)| (*id, a.name().to_owned()))
                        .collect();
                    dirty = true;
                }
            });
            for s in Shard::all() {
                if changed & s.bit() != 0 && self.tokens[s.index()].is_none() {
                    self.groups[s.index()].clear();
                    dirty = true;
                }
            }
            if !dirty {
                return false;
            }
        }
        self.by_name.clear();
        self.duplicates.clear();
        for (id, name) in self.groups.iter().flatten() {
            if self.by_name.insert(name.clone(), *id).is_some() {
                self.duplicates.insert(name.clone());
            }
        }
        true
    }
}
