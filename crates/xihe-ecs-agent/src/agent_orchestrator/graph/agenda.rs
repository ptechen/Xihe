//! 跨帧目标队列。支持单运行时切换和多运行时并行推进。
use super::*;

/// 一个长期目标的状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum GoalState {
    /// 等待前置目标或可用执行槽。
    Pending,
    /// 持有当前任务图。
    Running,
    /// 独立验收结果。
    Done(Result<(), String>),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    goal: SubGoal,
    #[serde(default)]
    scope: Option<(String, std::collections::BTreeSet<String>)>,
    after: Vec<u64>,
    priority: i32,
    revisions: usize,
    state: GoalState,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rule {
    worker: String,
    goal: SubGoal,
    priority: i32,
    remaining: usize,
    consumed: std::collections::BTreeSet<u64>,
}

/// 保存在世界和检查点中的有界目标队列。序号不复用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agenda {
    next: u64,
    active: Option<u64>,
    #[serde(default)]
    lanes: BTreeMap<usize, u64>,
    #[serde(default)]
    discoveries: std::collections::BTreeSet<(String, u64)>,
    items: BTreeMap<u64, Item>,
    rules: Vec<Rule>,
    capacity: usize,
    #[serde(skip)]
    names: crate::agent::names::Names,
}
impl Default for Agenda {
    fn default() -> Self {
        Self::new(64)
    }
}
impl Agenda {
    /// 容量包括可供依赖的已完成目标。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            names: Default::default(),
            active: None,
            lanes: Default::default(),
            discoveries: Default::default(),
            next: 0,
            items: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
    /// 仅接受已有目标为前置依赖，从而禁止循环。
    pub fn enqueue(&mut self, goal: Goal, priority: i32, after: &[u64]) -> Option<u64> {
        if goal.first.target.trim().is_empty()
            || goal.first.request.trim().is_empty()
            || after.iter().any(|id| !self.items.contains_key(id))
        {
            return None;
        }
        while self.items.len() >= self.capacity {
            let old =
                self.items
                    .iter()
                    .find(|(id, item)| {
                        matches!(item.state, GoalState::Done(_))
                            && !after.contains(id)
                            && !self.items.values().any(|i| {
                                matches!(i.state, GoalState::Pending) && i.after.contains(id)
                            })
                    })?
                    .0
                    .to_owned();
            self.items.remove(&old);
        }
        self.next = self.next.checked_add(1)?;
        self.items.insert(
            self.next,
            Item {
                goal: goal.first,
                scope: None,
                after: after.to_vec(),
                priority,
                revisions: goal.revisions,
                state: GoalState::Pending,
            },
        );
        Some(self.next)
    }
    /// 按未处理的负反馈触发规划。模型只读取宿主提供的目标描述。
    /// 同一队列最多生成 limit 个补救任务，执行前再由宿主核准输入。
    pub async fn discover_goal(
        &mut self,
        world: &World,
        worker: &str,
        planner: &Planner,
        limit: usize,
        accept: impl FnOnce(&SubGoal) -> bool,
    ) -> SysResult<Option<u64>> {
        if self.discoveries.len() >= limit {
            return Ok(None);
        }
        self.names.refresh(world);
        if self.names.duplicates.contains(worker) {
            return Err(invalid("ambiguous worker"));
        }
        let Some(record) = self
            .names
            .by_name
            .get(worker)
            .and_then(|id| world.get::<crate::Learning>(*id))
            .and_then(|l| {
                l.experiences().iter().find(|r| {
                    matches!(
                        r.feedback,
                        Some(crate::Feedback::Rejected | crate::Feedback::Correct(_))
                    ) && !self.discoveries.contains(&(worker.to_owned(), r.id))
                })
            })
            .map(|r| r.id)
        else {
            return Ok(None);
        };
        let proposal = planner.start(0).await?;
        if !accept(&proposal.goal.first) {
            return Err(invalid("goal not authorized"));
        }
        let Some(id) = self.enqueue(proposal.goal, 0, &[]) else {
            return Ok(None);
        };
        self.items.get_mut(&id).unwrap().scope = Some((proposal.objective, proposal.allowed));
        self.discoveries.insert((worker.to_owned(), record));
        Ok(Some(id))
    }
    /// 收到新的负反馈时自动生成宿主授权的补救目标。每条规则有独立上限。
    pub fn on_rejection(&mut self, worker: &str, goal: SubGoal, priority: i32, limit: usize) {
        self.rules.push(Rule {
            worker: worker.to_owned(),
            goal,
            priority,
            remaining: limit,
            consumed: Default::default(),
        });
    }
    /// 调整等待中目标的优先级，数字越大越优先。
    pub fn reprioritize(&mut self, id: u64, priority: i32) -> bool {
        let Some(item) = self
            .items
            .get_mut(&id)
            .filter(|i| i.state == GoalState::Pending)
        else {
            return false;
        };
        item.priority = priority;
        true
    }
    /// 查询保留的目标。
    pub fn state(&self, id: u64) -> Option<&GoalState> {
        self.items.get(&id).map(|i| &i.state)
    }
    /// 当前目标编号。
    pub fn active(&self) -> Option<u64> {
        self.active
    }
    /// 等待中的目标数量。
    pub fn pending(&self) -> usize {
        self.items
            .values()
            .filter(|i| i.state == GoalState::Pending)
            .count()
    }
    fn discover(&mut self, world: &World) {
        if self.rules.iter().all(|r| r.remaining == 0) {
            return;
        }
        self.names.refresh(world);
        for n in 0..self.rules.len() {
            let rule = &mut self.rules[n];
            if rule.remaining == 0 || self.names.duplicates.contains(&rule.worker) {
                continue;
            }
            let Some(l) = self
                .names
                .by_name
                .get(&rule.worker)
                .and_then(|id| world.get::<crate::Learning>(*id))
            else {
                continue;
            };
            let records = l.experiences();
            rule.consumed
                .retain(|id| records.front().is_some_and(|r| r.id <= *id));
            let pending: Vec<_> = records
                .iter()
                .filter(|e| {
                    !rule.consumed.contains(&e.id)
                        && matches!(
                            e.feedback,
                            Some(crate::Feedback::Rejected | crate::Feedback::Correct(_))
                        )
                })
                .take(rule.remaining)
                .map(|e| e.id)
                .collect();
            for id in pending {
                let rule = &self.rules[n];
                let goal = Goal {
                    first: rule.goal.clone(),
                    revisions: 0,
                };
                if self.enqueue(goal, rule.priority, &[]).is_none() {
                    break;
                }
                self.rules[n].consumed.insert(id);
                self.rules[n].remaining -= 1;
            }
        }
    }
    /// 将就绪的目标分配给调用方提供的本地运行时，每槽独立推进指定帧数。
    /// 跨帧必须保持槽位顺序，恢复时需同时恢复队列和每个执行槽。
    pub async fn run_parallel(
        &mut self,
        lanes: &mut [crate::AgentRuntime],
        frames: u64,
    ) -> SysResult<usize> {
        if frames == 0
            || lanes.is_empty()
            || self.active.is_some()
            || self.lanes.keys().any(|i| *i >= lanes.len())
        {
            return Err(invalid("invalid lane set or active serial agenda"));
        }
        for (i, lane) in lanes.iter().enumerate() {
            let world = lane.app().world();
            let graph = world
                .resource::<TaskGraph>()
                .ok_or_else(|| invalid("missing lane graph"))?;
            if world.has_resource::<Agenda>()
                || graph.cluster_run.is_some()
                || match self.lanes.get(&i) {
                    Some(&id) => {
                        graph.progress().and_then(|p| p.agenda_id) != Some(id)
                            || self.state(id) != Some(&GoalState::Running)
                    }
                    None => {
                        !graph.nodes.is_empty()
                            && graph
                                .progress()
                                .is_none_or(|p| p.agenda_id.is_none() || p.outcome().is_none())
                    }
                }
            {
                return Err(invalid("lane graph mismatch"));
            }
        }
        self.propagate_failures();
        let mut ready: Vec<_> = self
            .items
            .iter()
            .filter(|(_, item)| {
                item.state == GoalState::Pending
                    && item
                        .after
                        .iter()
                        .all(|d| matches!(self.state(*d), Some(GoalState::Done(Ok(())))))
            })
            .map(|(&id, item)| (std::cmp::Reverse(item.priority), id))
            .collect();
        ready.sort_unstable();
        for (i, lane) in lanes.iter_mut().enumerate() {
            if self.lanes.contains_key(&i) {
                continue;
            }
            let world = lane.app_mut().world_mut();
            for &(_, id) in &ready {
                let item = self.items.get_mut(&id).unwrap();
                if item.state != GoalState::Pending {
                    continue;
                }
                let Ok(graph) = item.plan(world, id) else {
                    continue;
                };
                *world.resource_mut::<TaskGraph>().unwrap() = graph;
                Work::ensure(world).begin_owned("task_graph", "task_graph");
                self.lanes.insert(i, id);
                item.state = GoalState::Running;
                break;
            }
        }
        if self.lanes.is_empty() && !ready.is_empty() {
            return Err(invalid("no eligible lane for ready goals"));
        }
        let runs = futures::future::join_all(
            lanes
                .iter_mut()
                .enumerate()
                .filter(|(i, _)| self.lanes.contains_key(i))
                .map(|(_, l)| l.run(frames)),
        )
        .await;
        let before = self.lanes.len();
        self.lanes.retain(|&i, id| {
            if let Some(result) = lanes[i]
                .app()
                .world()
                .resource::<TaskGraph>()
                .and_then(TaskGraph::progress)
                .and_then(GoalProgress::outcome)
            {
                self.items.get_mut(id).unwrap().state = GoalState::Done(result.clone());
                false
            } else {
                true
            }
        });
        self.propagate_failures();
        for run in runs {
            run?;
        }
        Ok(before - self.lanes.len())
    }
    fn propagate_failures(&mut self) {
        let mut failed = std::collections::BTreeSet::new();
        for (&id, item) in &mut self.items {
            if item.state == GoalState::Pending && item.after.iter().any(|d| failed.contains(d)) {
                item.state = GoalState::Done(Err("prerequisite failed".into()));
            }
            if matches!(item.state, GoalState::Done(Err(_))) {
                failed.insert(id);
            }
        }
    }
    fn drive(&mut self, world: &mut World) -> SysResult {
        if !self.lanes.is_empty() {
            return Err(invalid("parallel agenda is running"));
        }
        self.discover(world);
        let graph = world
            .resource::<TaskGraph>()
            .ok_or_else(|| invalid("install TaskGraph before AgendaDriver"))?;
        let mut run = graph.cluster_run.clone();
        if let Some(id) = self.active {
            let p = graph
                .progress
                .as_ref()
                .filter(|p| p.agenda_id == Some(id))
                .ok_or_else(|| invalid("agenda lost its task graph"))?;
            let Some(result) = p.outcome() else {
                return Ok(());
            };
            self.items
                .get_mut(&id)
                .ok_or_else(|| invalid("missing active goal"))?
                .state = GoalState::Done(result.clone());
            self.active = None;
        } else if !graph.nodes.is_empty()
            && graph
                .progress
                .as_ref()
                .is_none_or(|p| p.agenda_id.is_none() || p.outcome().is_none())
        {
            return Err(invalid("agenda cannot replace an unrelated graph"));
        }
        loop {
            self.propagate_failures();
            let Some((&id, item)) = self
                .items
                .iter()
                .filter(|(_, i)| {
                    i.state == GoalState::Pending
                        && i.after
                            .iter()
                            .all(|d| matches!(self.state(*d), Some(GoalState::Done(Ok(())))))
                })
                .max_by_key(|(id, i)| (i.priority, std::cmp::Reverse(**id)))
            else {
                break;
            };
            let planned = item.plan(world, id);
            let item = self.items.get_mut(&id).unwrap();
            match planned {
                Err(e) => item.state = GoalState::Done(Err(e.to_string())),
                Ok(mut graph) => {
                    graph.cluster_run = run.take();

                    *world.resource_mut::<TaskGraph>().unwrap() = graph;
                    self.active = Some(id);
                    item.state = GoalState::Running;
                    Work::ensure(world).begin_owned("task_graph", "task_graph");
                    break;
                }
            }
        }
        Ok(())
    }
}

/// 在 GraphDriver、GoalDriver 和经验收集之后安装，初始资源为 Agenda 与空 TaskGraph。
pub struct AgendaDriver;
#[async_trait]
impl System for AgendaDriver {
    fn name(&self) -> &str {
        "agenda"
    }
    fn access(&self) -> Access {
        Access::tracked_component::<ReactAgent>()
            .and_write_resource::<Agenda>()
            .and_write_resource::<TaskGraph>()
            .and_write_resource::<Work>()
            .and_read_component::<WorkerProfile>()
            .and_read_component::<crate::Learning>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        ctx.world
            .with_existing(&self.access(), |world| {
                let Some(slot) = world.resource_mut::<Agenda>() else {
                    return Ok(());
                };
                let mut agenda = std::mem::take(slot);
                let result = agenda.drive(world);
                *world.resource_mut::<Agenda>().unwrap() = agenda;
                result
            })
            .await
    }
}

impl Item {
    fn plan(&self, world: &World, id: u64) -> SysResult<TaskGraph> {
        let mut graph = Goal {
            first: self.goal.clone(),
            revisions: self.revisions,
        }
        .scoped(world, self.scope.as_ref().map(|s| s.1.clone()))?;
        let p = graph.progress.as_mut().unwrap();
        p.agenda_id = Some(id);
        p.objective = self.scope.as_ref().map(|s| s.0.clone());
        Ok(graph)
    }
}

/// 在验收之后、队列派发之前，根据未处理的负反馈规划新目标。
/// 尝试次数保存在队列内，授权拒绝或模型失败也会消耗预算。
pub struct GoalDiscovery {
    entity: crate::Entity,
    planner: Planner,
    limit: usize,
    accept: Box<dyn Fn(&SubGoal) -> bool + Send + Sync>,
}
impl GoalDiscovery {
    /// 只有通过宿主输入检查的目标才能入队。能力及其依赖还受 Planner 白名单限制。
    pub fn new(
        entity: crate::Entity,
        planner: Planner,
        limit: usize,
        accept: impl Fn(&SubGoal) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            entity,
            planner,
            limit,
            accept: Box::new(accept),
        }
    }
}
#[async_trait]
impl System for GoalDiscovery {
    fn name(&self) -> &str {
        "goal_discovery"
    }
    fn access(&self) -> Access {
        let s = Shard::of(self.entity);
        Access::read_shard::<ReactAgent>(s)
            .and_read_shard::<crate::Learning>(s)
            .and_write_resource::<Agenda>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        let Some((name, key)) = ctx
            .world
            .with_existing(&self.access(), |w| {
                let agenda = w.resource::<Agenda>()?;
                if agenda.discoveries.len() >= self.limit {
                    return None;
                }
                let worker = w.get::<ReactAgent>(self.entity)?.name();
                let e = w
                    .get::<crate::Learning>(self.entity)?
                    .experiences()
                    .iter()
                    .find(|r| {
                        matches!(
                            r.feedback,
                            Some(crate::Feedback::Rejected | crate::Feedback::Correct(_))
                        ) && !agenda.discoveries.contains(&(worker.to_owned(), r.id))
                    })?;
                let (name, key, record) = (worker.to_owned(), e.key(), e.id);
                w.resource_mut::<Agenda>()?
                    .discoveries
                    .insert((name.clone(), record));
                Some((name, key))
            })
            .await
        else {
            return Ok(());
        };
        let plan = tokio::select! {
            _=ctx.stop_token().wait()=>return Ok(()),
            result=self.planner.start(0)=>result,
        };
        let Ok(proposal) = plan else {
            tracing::warn!("goal discovery unavailable");
            return Ok(());
        };
        if !(self.accept)(&proposal.goal.first) {
            return Ok(());
        }
        ctx.world
            .with_existing(&self.access(), |w| {
                if w.get::<ReactAgent>(self.entity)
                    .is_none_or(|a| a.name() != name)
                    || w.get::<crate::Learning>(self.entity)
                        .is_none_or(|l| !l.experiences().iter().any(|e| e.key() == key))
                {
                    return;
                }
                if let Some(a) = w.resource_mut::<Agenda>()
                    && let Some(id) = a.enqueue(proposal.goal, 0, &[])
                {
                    a.items.get_mut(&id).unwrap().scope =
                        Some((proposal.objective, proposal.allowed));
                }
            })
            .await;
        Ok(())
    }
}
