//! 仅重新检查发生写入的分片。名字的所有权包括已结束的常驻任务。
use super::*;
use crate::WorldView;
use std::collections::BTreeSet;

#[derive(Default)]
struct Group {
    names: Vec<(Entity, String)>,
    cursor: crate::ecs_core::storage::Cursor,
    runnable: BTreeSet<Entity>,
    needs_binding: BTreeSet<Entity>,
    busy: BTreeSet<Entity>,
}

#[derive(Default)]
pub(super) struct AgentIndex {
    revisions: [Option<Arc<()>>; Shard::COUNT],
    groups: [Group; Shard::COUNT],
    duplicates: bool,
    ready: Vec<Entity>,
}

impl AgentIndex {
    pub(super) fn refresh(&mut self, view: &WorldView) {
        let mut renamed = false;
        let changed = view.changed_shards::<ReactAgent>(&mut self.revisions, |shard, part| {
            let group = &mut self.groups[shard.index()];
            let delta = part.updates(&mut group.cursor);
            if delta.is_none() {
                group.runnable.clear();
                group.needs_binding.clear();
                group.busy.clear();
                if group.names.len() != part.len() {
                    renamed = true;
                    group.names.truncate(part.len());
                }
            }
            let mut visit = |i: usize, entity: &Entity, agent: &ReactAgent| {
                group.runnable.remove(entity);
                group.needs_binding.remove(entity);
                group.busy.remove(entity);
                if group
                    .names
                    .get(i)
                    .is_none_or(|(old, name)| old != entity || name != agent.name())
                {
                    renamed = true;
                    let item = (*entity, agent.name().to_owned());
                    if i == group.names.len() {
                        group.names.push(item);
                    } else {
                        group.names[i] = item;
                    }
                }
                if agent.awaits_model() || agent.has_decision() {
                    group.runnable.insert(*entity);
                }
                if agent.decision.is_none()
                    && agent
                        .awaiting
                        .as_ref()
                        .is_some_and(ParkedApproval::needs_binding)
                {
                    group.needs_binding.insert(*entity);
                }
                if agent.status == AgentStatus::Working || agent.has_decision() {
                    group.busy.insert(*entity);
                }
            };
            if let Some(ids) = delta {
                for entity in ids {
                    if let Some((i, agent)) = part.find(entity) {
                        visit(i, &entity, agent);
                    }
                }
            } else {
                for (i, (id, agent)) in part.iter().enumerate() {
                    visit(i, id, agent);
                }
            }
        });
        if changed == 0 {
            return;
        }
        for shard in Shard::all() {
            if changed & shard.bit() != 0 && self.revisions[shard.index()].is_none() {
                self.groups[shard.index()] = Group::default();
                renamed = true;
            }
        }
        if renamed {
            let mut names = std::collections::HashSet::new();
            self.duplicates = self
                .groups
                .iter()
                .flat_map(|group| &group.names)
                .any(|(_, name)| !names.insert(name));
        }
        self.ready.clear();
        self.ready
            .extend(self.groups.iter().flat_map(|g| g.runnable.iter().copied()));
        // 保持原有按实体槽位遍历的顺序。
        self.ready.sort_unstable();
    }

    pub(super) fn runnable(&self) -> &[Entity] {
        &self.ready
    }

    pub(super) fn busy(&self) -> bool {
        self.groups.iter().any(|group| !group.busy.is_empty())
    }

    pub(super) async fn prepare(&mut self, ctx: &ReactFrame, pool: &ExecutionPool) {
        ctx.world
            .with_access(&INDEX_READ, |view| self.refresh(view))
            .await;
        let mut access = Access::empty();
        for shard in Shard::all() {
            let group = &self.groups[shard.index()];
            if !group.runnable.is_empty() {
                access = access
                    .and_read_shard::<ReactAgent>(shard)
                    .and_write_shard::<Learning>(shard);
            }
            if !group.needs_binding.is_empty() {
                access = access.and_write_shard::<ReactAgent>(shard);
            }
        }
        if self.duplicates {
            // 发生冲突时需要同时核对所有权，防止把已改名的实体当作重复工作者。
            access = access.and_write_component::<ReactAgent>();
        }
        if access.is_empty() {
            return;
        }
        let bindings: Vec<_> = self
            .groups
            .iter()
            .flat_map(|g| g.needs_binding.iter().copied())
            .collect();
        let bind = !bindings.is_empty();
        if bind {
            access = access.and_read_resource::<ToolRegistry>();
        }
        if !self.ready.is_empty() {
            access = access.and_read_resource::<LlmService>();
        }
        ctx.world.with_existing(&access, |world| {
            world.edit_selected::<Learning, _>(&self.ready, |entity, learning, others| {
                if let Some(agent) = others.get::<ReactAgent>(entity)
                    && (agent.awaits_model() || agent.has_decision())
                {
                    let service = agent.service_for(Some(pool), others.resource());
                    learning.begin(agent, service.as_ref().is_some_and(LlmService::is_replay));
                }
            });
            if bind {
                world.edit_selected::<ReactAgent, _>(&bindings, |_, agent, resources| {
                    if agent.decision.is_none() && let Some(pending) = &mut agent.awaiting {
                        pending.bind_if_missing(resources.resource::<ToolRegistry>());
                    }
                });
            }
            if self.duplicates {
                let mut events = Vec::new();
                let mut owners = std::collections::HashSet::new();
                let duplicates: Vec<_> = world.query::<(Entity, &ReactAgent)>()
                    .filter_map(|(entity, agent)| (!owners.insert(agent.name()) && agent.status.is_open()).then_some(entity))
                    .collect();
                drop(owners);
                for entity in duplicates {
                    let agent = world.get_mut::<ReactAgent>(entity).unwrap();
                    let name = agent.name().to_owned();
                    agent.fail(&AgentError::config(format!(
                        "duplicate agent name `{name}`: agent names must be unique, so their correlation keys do not collide and share a journal"
                    )));
                    events.push(EventKind::Agent { name, status: agent.status.as_str().to_owned() });
                }
                ctx.emit(events);
            }
        }).await;
    }
}
