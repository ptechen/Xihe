use super::*;

/// 在图派发后、推理前切换策略。外部持久化只需保存 MetaRouter 统计量。
pub(crate) struct Routing {
    access: Access,
    trials: Vec<MetaTrial>,
    slots: BTreeMap<Entity, usize>,
    shards: [Vec<usize>; Shard::COUNT],
    cursors: [[crate::ecs_core::storage::Cursor; Shard::COUNT]; 2],
    tasks: BTreeMap<Entity, u64>,
    changed: Vec<usize>,
}
impl Routing {
    pub(crate) fn new(router: &MetaRouter, trials: Vec<MetaTrial>) -> SysResult<Self> {
        let mut ids = BTreeSet::new();
        if trials
            .iter()
            .any(|t| !Arc::ptr_eq(&router.identity, &t.router) || !ids.insert(t.entity))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "meta",
                "foreign or duplicate trial",
            ));
        }
        let mask = ids.into_iter().fold(0, |m, id| m | Shard::of(id).bit());
        let access = Shard::all().filter(|s| mask & s.bit() != 0).fold(
            Access::write_resource::<MetaRouter>(),
            |a, s| {
                a.and_write_shard::<ReactAgent>(s)
                    .and_read_shard::<Learning>(s)
            },
        );
        let mut shards: [Vec<usize>; Shard::COUNT] = Default::default();
        let slots = trials
            .iter()
            .enumerate()
            .map(|(i, t)| {
                shards[Shard::of(t.entity).index()].push(i);
                (t.entity, i)
            })
            .collect();
        Ok(Self {
            trials,
            shards,
            slots,
            cursors: Default::default(),
            access,
            tasks: Default::default(),
            changed: Vec::new(),
        })
    }
}
#[async_trait::async_trait]
impl System for Routing {
    fn name(&self) -> &str {
        "routing"
    }
    fn access(&self) -> Access {
        self.access.clone()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        ctx.world
            .with_existing(&self.access(), |w| {
                let invalid = || {
                    crate::ecs_schedule::SystemError::new(
                        "meta",
                        "routing requires matching authorization",
                    )
                };
                let active = w.resource::<MetaRouter>().ok_or_else(invalid)?;
                if self
                    .trials
                    .first()
                    .is_some_and(|t| !Arc::ptr_eq(&active.identity, &t.router))
                {
                    return Err(invalid());
                }
                // 以注册顺序处理去重后的变化。结构变化或日志溢出只重扫对应分片。
                let changed = &mut self.changed;
                changed.clear();
                for shard in Shard::all() {
                    let i = shard.index();
                    if self.shards[i].is_empty() {
                        continue;
                    }
                    let agents = w
                        .projected_shard::<ReactAgent>(shard)
                        .and_then(|s| s.updates(&mut self.cursors[0][i]));
                    let reviews = w
                        .projected_shard::<Learning>(shard)
                        .and_then(|s| s.updates(&mut self.cursors[1][i]));
                    if let (Some(a), Some(l)) = (agents, reviews) {
                        changed.extend(a.chain(l).filter_map(|id| self.slots.get(&id).copied()));
                    } else {
                        changed.extend(self.shards[i].iter().copied());
                    }
                }
                if changed.is_empty() {
                    return Ok(());
                }
                changed.sort_unstable();
                changed.dedup();
                let mut router =
                    std::mem::take(w.resource_mut::<MetaRouter>().ok_or_else(invalid)?);
                let result = (|| {
                    for &idx in changed.iter() {
                        let trial = &mut self.trials[idx];
                        let id = trial.entity;
                        let Some(l) = w.get::<Learning>(id) else {
                            continue;
                        };
                        if !Arc::ptr_eq(&l.member, &trial.member)
                            || !Arc::ptr_eq(&trial.router, &router.identity)
                        {
                            return Err(invalid());
                        }
                        router.observe_learning(trial, l);
                        let Some(a) = w.get::<ReactAgent>(id) else {
                            continue;
                        };
                        if !a.awaits_model()
                            || a.turns() != 0
                            || self.tasks.get(&id) == Some(&a.task_id())
                        {
                            continue;
                        }
                        let arm = router.select(&trial.domain).ok_or_else(invalid)?;
                        if trial.strategy != arm.id {
                            let next = l.started.checked_add(1).ok_or_else(invalid)?;
                            a.conversation()
                                .turns()
                                .last()
                                .filter(|t| t.speaker == crate::agent_memory::Speaker::User)
                                .ok_or_else(invalid)?;
                            let agent = w.get_mut::<ReactAgent>(id).ok_or_else(invalid)?;
                            trial.assign(agent, arm, next);
                        }
                        self.tasks
                            .insert(id, w.get::<ReactAgent>(id).unwrap().task_id());
                    }
                    Ok(())
                })();
                *w.resource_mut::<MetaRouter>().unwrap() = router;
                if result.is_err() {
                    self.cursors = Default::default();
                }
                result
            })
            .await
    }
}
