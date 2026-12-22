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
    #[serde(default)]
    source: Option<String>,
    goal: SubGoal,
    #[serde(default)]
    scope: Option<(String, std::collections::BTreeSet<String>)>,
    after: Vec<u64>,
    priority: i32,
    revisions: usize,
    state: GoalState,
    #[serde(default)]
    remaining: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rule {
    worker: String,
    goal: SubGoal,
    priority: i32,
    remaining: usize,
    consumed: std::collections::BTreeSet<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Approved {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    remaining: Option<u64>,
    first: SubGoal,
    priority: i32,
    revisions: usize,
    scope: Option<(String, std::collections::BTreeSet<String>)>,
}
impl From<PlannedGoal> for Approved {
    fn from(p: PlannedGoal) -> Self {
        Self {
            remaining: None,
            first: p.goal.first,
            source: None,
            priority: 0,
            revisions: p.goal.revisions,
            scope: Some((p.objective, p.allowed)),
        }
    }
}
/// 保存在世界和检查点中的有界目标队列。序号不复用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agenda {
    next: u64,
    active: Option<u64>,
    #[serde(default)]
    concurrent: bool,
    #[serde(default)]
    lanes: BTreeMap<usize, u64>,
    #[serde(default)]
    discoveries: std::collections::BTreeSet<(String, u64)>,
    #[serde(default)]
    backlog: VecDeque<Approved>,
    #[serde(default)]
    explorations: BTreeMap<String, Exploration>,
    items: BTreeMap<u64, Item>,
    rules: Vec<Rule>,
    capacity: usize,
    #[serde(skip)]
    names: crate::agent::names::Names,
    #[serde(skip)]
    directory: capability::Directory,
}
impl Default for Agenda {
    fn default() -> Self {
        Self::new(64)
    }
}
impl Agenda {
    /// 允许所有依赖已满足的目标在同一个 World 并行推进。工作者仍然独占每次分派。
    pub fn concurrent(mut self) -> Self {
        self.concurrent = true;
        self
    }
    /// 所有当前运行的目标。
    pub fn running(&self) -> impl Iterator<Item = u64> + '_ {
        self.items
            .iter()
            .filter_map(|(&id, i)| (i.state == GoalState::Running).then_some(id))
    }

    /// 容量包括可供依赖的已完成目标。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            names: Default::default(),
            directory: Default::default(),
            active: None,
            concurrent: false,
            lanes: Default::default(),
            discoveries: Default::default(),
            backlog: Default::default(),
            next: 0,
            explorations: Default::default(),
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
                source: None,
                goal: goal.first,
                scope: None,
                after: after.to_vec(),
                priority,
                revisions: goal.revisions,
                state: GoalState::Pending,
                remaining: None,
            },
        );
        Some(self.next)
    }
    /// 已经通过授权但尚未获得队列槽位的目标数。保存在队列检查点内。
    pub fn awaiting_capacity(&self) -> usize {
        self.backlog.len()
    }
    fn flush_backlog(&mut self) {
        while let Some(next) = self.backlog.front() {
            let Some(id) = self.enqueue(
                Goal {
                    first: next.first.clone(),
                    revisions: next.revisions,
                },
                next.priority,
                &[],
            ) else {
                break;
            };
            let item = self.items.get_mut(&id).unwrap();
            let approval = self.backlog.pop_front().unwrap();
            item.scope = approval.scope;
            item.source = approval.source;
            item.remaining = approval.remaining;
        }
    }
    /// 按未处理的负反馈触发规划。模型只读取宿主提供的目标描述。
    /// 同一队列最多尝试 limit 次规划。模型失败或宿主拒绝也会消耗本条反馈和预算。
    /// 容量不足时返回 None，已核准的计划留在 awaiting_capacity 队列。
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
        if self.names.refresh(world) {
            self.directory = Default::default();
        }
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
        self.discoveries.insert((worker.to_owned(), record));
        let proposal = planner.start(0).await?;
        if !accept(&proposal.goal.first) {
            return Err(invalid("goal not authorized"));
        }
        self.backlog.push_back(proposal.into());
        self.flush_backlog();
        Ok(self.backlog.is_empty().then_some(self.next))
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
    /// 将尚未执行的目标限定为最多等待指定数量的调度帧。已在执行的工作不会被抢占。
    pub fn limit_wait(&mut self, id: u64, frames: u64) -> bool {
        let Some(item) = self
            .items
            .get_mut(&id)
            .filter(|i| i.state == GoalState::Pending)
        else {
            return false;
        };
        item.remaining = Some(frames);
        true
    }
    fn age(&mut self, frames: u64) {
        // 剩余 N 帧可在这 N 帧内派发，下一帧开始时才失效。
        let within_limit = |remaining: &mut Option<u64>| {
            let Some(left) = remaining else { return true };
            if *left == 0 || *left < frames {
                return false;
            }
            *left -= frames;
            true
        };
        for item in self
            .items
            .values_mut()
            .filter(|i| i.state == GoalState::Pending)
        {
            if !within_limit(&mut item.remaining) {
                item.state = GoalState::Done(Err("goal expired".into()));
            }
        }
        self.backlog.retain_mut(|i| within_limit(&mut i.remaining));
        self.propagate_failures();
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
        if self.names.refresh(world) {
            self.directory = Default::default();
        }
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
                if rule.goal.target.trim().is_empty() || rule.goal.request.trim().is_empty() {
                    break;
                }
                self.backlog.push_back(Approved {
                    source: None,
                    remaining: None,
                    first: rule.goal.clone(),
                    revisions: 0,
                    priority: rule.priority,
                    scope: None,
                });
                self.rules[n].consumed.insert(id);
                self.rules[n].remaining -= 1;
            }
        }
    }
    /// 将就绪的目标分配给调用方提供的本地运行时，每槽独立推进指定帧数。
    /// 等待中的目标按各槽实际运行帧数的最大值计时。
    /// 跨帧必须保持槽位顺序，恢复时需同时恢复队列和每个执行槽。
    pub async fn run_parallel(
        &mut self,
        lanes: &mut [crate::AgentRuntime],
        frames: u64,
    ) -> SysResult<usize> {
        if self.concurrent
            || frames == 0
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
        // 派发前淘汰已耗尽期限的目标，等执行槽返回后再扣除实际帧数。
        self.age(0);
        self.flush_backlog();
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
            if ready.is_empty() {
                break;
            }
            let mut names = crate::agent::names::Names::default();
            names.refresh(world);
            let mut directory = capability::Directory::default();
            directory.refresh(world, false);
            for &(_, id) in &ready {
                let item = self.items.get_mut(&id).unwrap();
                if item.state != GoalState::Pending {
                    continue;
                }
                let Ok(graph) = item.indexed(world, id, &HashSet::new(), &directory, &names) else {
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
        let driver = crate::Driver::new(frames);
        let runs = futures::future::join_all(
            lanes
                .iter_mut()
                .enumerate()
                .filter(|(i, _)| self.lanes.contains_key(i))
                .map(|(_, lane)| driver.drive_counted(lane.app_mut())),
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
        let elapsed = runs.iter().map(|(count, _)| *count).max().unwrap_or(0);
        self.age(elapsed);
        for (_, run) in runs {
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
    fn drive_concurrent(&mut self, world: &mut World) -> SysResult {
        let root = world
            .resource_mut::<TaskGraph>()
            .ok_or_else(|| invalid("missing graph"))?;
        if self.active.is_some()
            || !root.nodes.is_empty()
            || self.running().any(|id| !root.parallel.contains_key(&id))
            || root
                .parallel
                .keys()
                .any(|id| self.state(*id) != Some(&GoalState::Running))
        {
            return Err(invalid("agenda and concurrent graphs disagree"));
        }
        root.parallel.retain(|id, g| {
            if let Some(result) = g.progress().and_then(GoalProgress::outcome) {
                self.items.get_mut(id).unwrap().state = GoalState::Done(result.clone());
                false
            } else {
                true
            }
        });
        loop {
            self.propagate_failures();
            self.flush_backlog();
            let mut ready: Vec<_> = self
                .items
                .iter()
                .filter(|(_, i)| {
                    i.state == GoalState::Pending
                        && i.after
                            .iter()
                            .all(|d| matches!(self.state(*d), Some(GoalState::Done(Ok(())))))
                })
                .map(|(&id, _)| id)
                .collect();
            if ready.is_empty() {
                break;
            }
            if self.names.refresh(world) {
                self.directory = Default::default();
            }
            self.directory.refresh(world, false);
            ready.sort_by_key(|id| (std::cmp::Reverse(self.items[id].priority), *id));
            let mut occupied: HashSet<_> = world
                .resource::<TaskGraph>()
                .unwrap()
                .parallel
                .values()
                .flat_map(TaskGraph::active_nodes)
                .filter(|n| {
                    n.remote.is_none() && matches!(n.state, TaskState::Running | TaskState::Waiting)
                })
                .map(|n| n.worker.clone())
                .collect();
            for id in ready {
                let item = self.items.get_mut(&id).unwrap();
                match item.indexed(world, id, &occupied, &self.directory, &self.names) {
                    Ok(mut g) => {
                        occupied.extend(
                            g.nodes
                                .values()
                                .filter(|n| n.remote.is_none())
                                .map(|n| n.worker.clone()),
                        );
                        g.priority = item.priority;
                        world
                            .resource_mut::<TaskGraph>()
                            .unwrap()
                            .parallel
                            .insert(id, g);
                        item.state = GoalState::Running;
                        Work::ensure(world).begin_owned("task_graph", "task_graph");
                    }
                    Err(e) => item.state = GoalState::Done(Err(e.to_string())),
                }
            }
        }
        Ok(())
    }
    fn drive(&mut self, world: &mut World) -> SysResult {
        if !self.lanes.is_empty() {
            return Err(invalid("parallel agenda is running"));
        }
        self.age(1);
        self.discover(world);
        if self.concurrent {
            return self.drive_concurrent(world);
        }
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
            self.flush_backlog();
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
            if self.names.refresh(world) {
                self.directory = Default::default();
            }
            self.directory.refresh(world, false);
            let planned = item.indexed(world, id, &HashSet::new(), &self.directory, &self.names);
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
            .and_tracked_component::<WorkerProfile>()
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
    fn indexed(
        &self,
        world: &World,
        id: u64,
        occupied: &HashSet<String>,
        directory: &capability::Directory,
        names: &crate::agent::names::Names,
    ) -> SysResult<TaskGraph> {
        if !names.duplicates.is_empty() {
            return Err(invalid("duplicate agent names"));
        }
        let candidates =
            directory.candidates(world, &self.goal.target, self.scope.as_ref().map(|s| &s.1))?;
        self.available(world, id, occupied, Some(&candidates))
    }
    fn available(
        &self,
        world: &World,
        id: u64,
        occupied: &HashSet<String>,
        candidates: Option<&std::collections::BTreeSet<Entity>>,
    ) -> SysResult<TaskGraph> {
        let mut graph = Goal {
            first: self.goal.clone(),
            revisions: self.revisions,
        }
        .available(
            world,
            self.scope.as_ref().map(|s| s.1.clone()),
            occupied,
            candidates,
        )?;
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
                if let Some(a) = w.resource_mut::<Agenda>() {
                    a.backlog.push_back(proposal.into());
                    a.flush_backlog();
                }
            })
            .await;
        Ok(())
    }
}

#[test]
fn parallel_wait_ages_backlog_until_the_last_eligible_frame() {
    let mut agenda = Agenda::new(1);
    for remaining in [Some(1), Some(3), Some(4), None] {
        agenda.backlog.push_back(Approved {
            source: None,
            remaining,
            first: SubGoal::new("qa", "work"),
            priority: 0,
            revisions: 0,
            scope: None,
        });
    }
    agenda.age(3);
    assert_eq!(agenda.awaiting_capacity(), 3);
    // 下一次派发应跳过已用完三帧的目标，并将剩余一帧的期限带入队列。
    agenda.age(0);
    agenda.flush_backlog();
    assert_eq!(agenda.items[&1].remaining, Some(1));
    assert_eq!(agenda.awaiting_capacity(), 1);
    assert_eq!(agenda.backlog[0].remaining, None);
}

#[test]
fn approved_goals_survive_full_queue_and_restore() {
    let mut a = Agenda::new(1);
    let id = a
        .enqueue(
            Goal {
                first: SubGoal::new("old", "first"),
                revisions: 0,
            },
            0,
            &[],
        )
        .unwrap();
    a.backlog.push_back(Approved {
        source: None,
        remaining: None,
        first: SubGoal::new("next", "second"),
        priority: 10,
        revisions: 3,
        scope: Some(("objective".into(), ["next".to_string()].into())),
    });
    a.flush_backlog();
    let mut a: Agenda = serde_json::from_slice(&serde_json::to_vec(&a).unwrap()).unwrap();
    assert_eq!(a.awaiting_capacity(), 1);
    a.items.get_mut(&id).unwrap().state = GoalState::Done(Ok(()));
    a.flush_backlog();
    assert_eq!(a.awaiting_capacity(), 0);
    assert!(
        a.items[&(id + 1)]
            .scope
            .as_ref()
            .unwrap()
            .1
            .contains("next")
    );
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Exploration {
    used: usize,
    wait: usize,
    seen: std::collections::BTreeSet<(String, String)>,
}

/// 周期性提出新目标，独立于错误反馈。预算、冷却帧和已采纳提案由 Agenda 保存。
pub struct Initiative {
    horizon: usize,
    interval: Option<std::time::Duration>,
    exhausted: bool,
    score: Box<dyn Fn(&SubGoal) -> Option<i32> + Send + Sync>,
    lifetime: Option<u64>,
    name: String,
    planner: Planner,
    budget: usize,
    cooldown: usize,
    revisions: usize,
    allow: Box<dyn Fn(&SubGoal) -> bool + Send + Sync>,
}
impl Initiative {
    /// 每次最多生成指定数量的里程碑。全体验收通过后才排队，按先后依赖执行。
    pub fn horizon(mut self, steps: std::num::NonZeroUsize) -> Self {
        self.horizon = steps.get();
        self
    }
    /// 空闲时按时间唤醒。首次运行立即触发，冷却单位改为定时周期。
    pub fn every(mut self, interval: std::time::Duration) -> Self {
        self.interval = Some(interval.max(std::time::Duration::from_millis(1)));
        self
    }
    /// 用宿主评分决定优先级。None 丢弃提案，等待期限只适用于未开始的工作。
    pub fn with_value(
        mut self,
        lifetime: u64,
        score: impl Fn(&SubGoal) -> Option<i32> + Send + Sync + 'static,
    ) -> Self {
        self.lifetime = Some(lifetime);
        self.score = Box::new(score);
        self
    }

    /// 使用稳定、唯一的任务域名。每次尝试都计费，宿主审核首个输入。
    pub fn new(
        name: impl Into<String>,
        planner: Planner,
        budget: usize,
        cooldown: usize,
        revisions: usize,
        allow: impl Fn(&SubGoal) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            interval: None,
            horizon: 1,
            exhausted: budget == 0,
            score: Box::new(|_| Some(0)),
            lifetime: None,
            name: name.into(),
            planner,
            budget,
            cooldown,
            revisions,
            allow: Box::new(allow),
        }
    }
}
#[async_trait]
impl System for Initiative {
    fn wake_when_idle(&self) -> bool {
        !self.exhausted && self.interval.is_some()
    }
    fn period(&self) -> Option<crate::ecs_schedule::Period> {
        self.interval.map(crate::ecs_schedule::Period::Time)
    }

    fn name(&self) -> &str {
        "initiative"
    }
    fn access(&self) -> Access {
        Access::write_resource::<Agenda>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if self.name.trim().is_empty() {
            return Err(invalid("empty initiative name"));
        }
        // 宿主在资源视图之外复核尚未启动的本来源目标。
        if self.lifetime.is_some() {
            let pending = ctx
                .world
                .with_resource::<Agenda, _>(|a| {
                    a.map(|a| {
                        a.items
                            .iter()
                            .filter(|(_, i)| {
                                i.source.as_ref() == Some(&self.name)
                                    && i.state == GoalState::Pending
                            })
                            .map(|(&id, i)| (id, i.goal.clone()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                })
                .await;
            let scores: Vec<_> = pending
                .into_iter()
                .map(|(id, g)| (id, (self.score)(&g)))
                .collect();
            if !scores.is_empty() {
                ctx.world
                    .with_existing(&self.access(), |w| {
                        if let Some(a) = w.resource_mut::<Agenda>() {
                            for (id, score) in scores {
                                if let Some(i) = a.items.get_mut(&id).filter(|i| {
                                    i.state == GoalState::Pending
                                        && i.source.as_ref() == Some(&self.name)
                                }) {
                                    match score {
                                        Some(priority) => i.priority = priority,
                                        None => {
                                            i.state = GoalState::Done(Err("goal retired".into()))
                                        }
                                    }
                                }
                            }
                            a.propagate_failures();
                        }
                    })
                    .await;
            }
        }
        let due = ctx
            .world
            .with_existing(&self.access(), |w| {
                let Some(a) = w.resource_mut::<Agenda>() else {
                    self.exhausted = true;
                    return None;
                };
                self.exhausted =
                    a.explorations.get(&self.name).map_or(0, |e| e.used) >= self.budget;
                if self.exhausted {
                    return None;
                }
                a.flush_backlog();
                let busy = a
                    .items
                    .values()
                    .filter(|i| !matches!(i.state, GoalState::Done(_)))
                    .count();
                if !a.backlog.is_empty() || busy >= a.capacity {
                    return None;
                }
                let e = a.explorations.entry(self.name.clone()).or_default();
                if e.wait > 0 {
                    e.wait -= 1;
                    return None;
                }
                e.used += 1;
                self.exhausted = e.used >= self.budget;
                e.wait = self.cooldown;
                Some((e.used, self.horizon.min(a.capacity - busy)))
            })
            .await;
        let Some((attempt, limit)) = due else {
            return Ok(());
        };
        let proposal = tokio::select! {
            _=ctx.stop_token().wait()=>return Ok(()),
            r=async {
                if self.horizon == 1 {
                    self.planner.start(self.revisions).await.map(|one| vec![one])
                } else {
                    self.planner.milestones(self.revisions,limit).await
                }
            }=>r,
        };
        let Ok(steps) = proposal else {
            tracing::warn!("initiative planner unavailable");
            return Ok(());
        };
        let mut batch = Vec::new();
        for step in steps {
            if !(self.allow)(&step.goal.first) {
                return Ok(());
            }
            let Some(priority) = (self.score)(&step.goal.first) else {
                return Ok(());
            };
            let mut approved = Approved::from(step);
            approved.priority = priority;
            approved.source = Some(self.name.clone());
            approved.remaining = self.lifetime;
            batch.push(approved);
        }
        ctx.world
            .with_existing(&self.access(), |w| {
                let a = w.resource_mut::<Agenda>()?;
                let e = a.explorations.get(&self.name)?;
                let keys: Vec<_> = batch
                    .iter()
                    .map(|p| (p.first.target.clone(), p.first.request.clone()))
                    .collect();
                if e.used != attempt || keys.iter().any(|k| e.seen.contains(k)) {
                    return None;
                }
                if batch.len() == 1 {
                    a.backlog.push_back(batch.pop()?);
                    a.flush_backlog();
                } else {
                    // 先在独立草稿中检查全部容量，不能因部分排队而跳过依赖。
                    let mut draft = a.clone();
                    let mut previous = None;
                    for p in batch {
                        let id = draft.enqueue(
                            Goal {
                                first: p.first,
                                revisions: p.revisions,
                            },
                            p.priority,
                            previous.as_slice(),
                        )?;
                        let item = draft.items.get_mut(&id)?;
                        item.scope = p.scope;
                        item.source = p.source;
                        item.remaining = p.remaining;
                        previous = Some(id);
                    }
                    draft.directory = std::mem::take(&mut a.directory);
                    *a = draft;
                }
                a.explorations.get_mut(&self.name)?.seen.extend(keys);
                Some(())
            })
            .await;
        Ok(())
    }
}
