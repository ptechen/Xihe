//! 分派时按名字定位工作者，跟踪与回收时核对带世代的实体句柄。
//! GraphDriver 放在 React 之前或之后均可，状态保存在 World 的 TaskGraph 中。

mod agenda;
mod capability;
#[cfg(feature = "cluster")]
mod distributed;
mod mission;
pub use agenda::{Agenda, AgendaDriver, GoalDiscovery, GoalState, Initiative};
#[cfg(feature = "cluster")]
pub use distributed::ClusterDriver;
mod team;
use super::*;
use crate::ecs_core::Shard;
pub use mission::{
    Assessment, Goal, GoalDriver, GoalProgress, PlanRevision, PlannedGoal, Planner, SubGoal,
    TaskEvidence, Verification,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
pub use team::{CapabilityScore, WorkerProfile};

// 分派身份仍由任务图的独占访问保护。工具执行只需在对应节点更新一位，
// 检查点克隆时复制其当前值，不能让后续写回改变已经采集的快照。
#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(transparent)]
struct EffectFlag(std::sync::atomic::AtomicBool);

impl EffectFlag {
    fn get(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    fn set(&self, value: bool) {
        self.0.store(value, std::sync::atomic::Ordering::Release);
    }
}

impl Clone for EffectFlag {
    fn clone(&self) -> Self {
        Self(self.get().into())
    }
}

fn invalid(reason: impl Into<String>) -> SystemError {
    SystemError::new("task_graph", reason)
}

/// 节点状态。依赖失败会阻止下游执行。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    /// 等待依赖或空闲工作者。
    Waiting,
    /// 已分派，可能正在等待人工审批。
    Running,
    /// 结果交给下游。
    Finished(String),
    /// 保存失败原因。
    Failed(String),
}

// 即使只开 persist 也必须识别远程节点，避免误发给同名的本地智能体。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Remote {
    capability: String,
    attempts: u32,
    prompt: Option<String>,
    #[serde(default = "legacy_dispatch")]
    dispatched: bool,
}

// 旧检查点没有派发标记，运行中节点可能已被接收。全新分派会显式重置标记。
fn legacy_dispatch() -> bool {
    true
}

/// 一个节点仅向一个工作者分派。重试默认关闭。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphTask {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<Remote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<(crate::agent::Spend, std::time::Duration)>,
    id: String,
    worker: String,
    #[serde(default)]
    assigned: Option<Entity>,
    #[serde(default)]
    assigned_task: Option<u64>,
    // 已核实原分派失效，等待图驱动处理重试或备用工作者。与旧快照缺失身份区分。
    #[serde(default)]
    assignment_lost: bool,
    // 在组件被移除后仍保留写入意图，直到该分派的整批结果写回。
    #[serde(default)]
    effect_pending: EffectFlag,
    #[serde(default)]
    checked: bool,
    question: String,
    dependencies: Vec<String>,
    state: TaskState,
    priority: i32,
    parent: Option<String>,
    retries: usize,
    #[serde(default)]
    attempt: usize,
    fallback: Option<String>,
}

impl GraphTask {
    /// 使用已注册到世界的智能体。
    pub fn new(
        id: impl Into<String>,
        worker: impl Into<String>,
        question: impl Into<String>,
    ) -> Self {
        Self {
            remote: None,
            receipt: None,
            id: id.into(),
            worker: worker.into(),
            assigned: None,
            assigned_task: None,
            assignment_lost: false,
            effect_pending: EffectFlag::default(),
            checked: false,
            question: question.into(),
            dependencies: vec![],
            state: TaskState::Waiting,
            priority: 0,
            parent: None,
            retries: 0,
            attempt: 0,
            fallback: None,
        }
    }

    fn assigned_worker<'w>(&self, world: &'w World) -> Option<(Entity, &'w ReactAgent)> {
        let entity = self.assigned?;
        let agent = world.get::<ReactAgent>(entity)?;
        (agent.name() == self.worker && self.assigned_task == Some(agent.task_id()))
            .then_some((entity, agent))
    }

    fn use_fallback(&mut self, agents: &HashMap<String, Entity>) {
        if let Some(other) = self.fallback.take()
            && other != self.worker
            && agents.contains_key(&other)
        {
            self.worker = other;
            self.retries = 0;
            self.parent = None;
            self.state = TaskState::Waiting;
        }
    }

    /// 就绪时动态创建独立会话，继承父级模型和权限，结束后回收。
    pub fn child(
        id: impl Into<String>,
        parent: impl Into<String>,
        question: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let mut task = Self::new(&id, format!("child/{id}"), question);
        task.parent = Some(parent.into());
        task
    }

    /// 等待此前置任务，结果按声明顺序追加到问题。
    #[must_use]
    pub fn after(mut self, id: impl Into<String>) -> Self {
        self.dependencies.push(id.into());
        self
    }

    /// 数值越大越优先；同优先级按节点 ID 排序。
    #[must_use]
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// 允许额外重试次数。仅用于可安全重复执行的工作。
    #[must_use]
    pub fn retries(mut self, retries: usize) -> Self {
        self.retries = retries;
        self
    }

    /// 重试耗尽后交给另一个常驻工作者一次。
    #[must_use]
    pub fn fallback(mut self, worker: impl Into<String>) -> Self {
        self.fallback = Some(worker.into());
        self
    }
}

// 仅缓存拓扑和需要检查的节点。结构变化或反序列化后重新建立。
#[derive(Clone, Debug, Default)]
struct Frontier {
    remote: bool,
    active: std::collections::BTreeMap<usize, String>,
    downstream: HashMap<String, Vec<(usize, String)>>,
}
impl Frontier {
    fn build(order: Vec<String>, nodes: &BTreeMap<String, GraphTask>) -> Self {
        let mut frontier = Self::default();
        for (rank, id) in order.into_iter().enumerate() {
            frontier.remote |= nodes[&id].remote.is_some();
            for dep in &nodes[&id].dependencies {
                frontier
                    .downstream
                    .entry(dep.clone())
                    .or_default()
                    .push((rank, id.clone()));
            }
            frontier.active.insert(rank, id);
        }
        frontier
    }
}

/// 一个 World 的图容器。独立目标各自拥有节点命名空间。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskGraph {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    parallel: BTreeMap<u64, TaskGraph>,
    #[serde(default)]
    priority: i32,
    #[serde(skip)]
    frontier: Option<Frontier>,
    #[serde(skip)]
    preflight: bool,
    #[serde(skip)]
    workers: crate::agent::names::Names,
    #[serde(skip)]
    retry_index: Option<Box<team::RetryIndex>>,
    #[serde(skip)]
    profiles: [Option<std::sync::Arc<()>>; Shard::COUNT],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cluster_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<GoalProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal: Option<team::Goal>,
    nodes: BTreeMap<String, GraphTask>,
    max_children: usize,
    #[serde(default)]
    run_id: Option<u64>,
}

impl Default for TaskGraph {
    fn default() -> Self {
        Self::new(8)
    }
}

impl TaskGraph {
    /// 限制同时存在的动态子智能体数，至少一个。
    pub fn new(max_children: usize) -> Self {
        Self {
            parallel: Default::default(),
            priority: 0,
            cluster_run: None,
            frontier: None,
            preflight: false,
            workers: Default::default(),
            retry_index: None,
            profiles: Default::default(),
            goal: None,
            progress: None,
            nodes: BTreeMap::new(),
            max_children: max_children.max(1),
            run_id: None,
        }
    }

    /// 按任意顺序添加节点，首次运行前须补全依赖。
    pub fn add(&mut self, task: GraphTask) -> SysResult<&mut Self> {
        if self.goal.is_some() || !self.parallel.is_empty() {
            return Err(invalid("planned graphs are closed to manual additions"));
        }
        if task.id.trim().is_empty() || self.nodes.contains_key(&task.id) {
            return Err(invalid(format!("empty or duplicate task ID: {}", task.id)));
        }
        self.frontier = None;
        self.preflight = false;
        self.nodes.insert(task.id.clone(), task);
        Ok(self)
    }

    pub(crate) fn set_effect_pending(&self, node: &str, entity: Entity, task: u64, pending: bool) {
        for g in self.parallel.values() {
            g.set_effect_pending(node, entity, task, pending);
        }
        if let Some(node) = self.nodes.get(node)
            && node.assigned == Some(entity)
            && node.assigned_task == Some(task)
        {
            node.effect_pending.set(pending);
        }
    }

    // 只给当前分派的实体和任务排序，避免复用工作者时继承旧优先级。
    pub(crate) fn dispatch_order(
        &self,
        entity: Entity,
        agent: &ReactAgent,
    ) -> Option<(std::cmp::Reverse<i32>, &str)> {
        if !self.parallel.is_empty() {
            return self
                .parallel
                .values()
                .find_map(|g| g.dispatch_order(entity, agent));
        }
        let node = self.nodes.get(agent.graph_node.as_ref()?)?;
        (node.state == TaskState::Running
            && node.assigned == Some(entity)
            && node.assigned_task == Some(agent.task_id()))
        .then_some((std::cmp::Reverse(node.priority), node.id.as_str()))
    }

    /// 同一世界中并行推进的目标图，验收完成后由 Agenda 回收。
    pub fn goal_graph(&self, id: u64) -> Option<&Self> {
        self.parallel.get(&id)
    }

    /// 按 ID 查询进度和输出。
    pub fn state(&self, id: &str) -> Option<&TaskState> {
        self.nodes.get(id).map(|node| &node.state)
    }

    /// 检查缺失依赖、重复边和环。分派前完成，错误不会部分启动图。
    pub fn validate(&self) -> SysResult {
        for (&id, g) in &self.parallel {
            if !self.nodes.is_empty()
                || !g.parallel.is_empty()
                || g.progress.as_ref().and_then(|p| p.agenda_id) != Some(id)
            {
                return Err(invalid("invalid concurrent goal graph"));
            }
            g.validate()?;
        }
        self.order().map(|_| ())
    }

    /// 验证并返回稳定的拓扑顺序，所有前置节点排在使用者之前。
    pub fn order(&self) -> SysResult<Vec<String>> {
        let mut degree = HashMap::new();
        let mut edges = HashMap::<&str, Vec<&str>>::new();
        let mut ready = VecDeque::new();
        for (id, node) in &self.nodes {
            let mut seen = HashSet::new();
            if let Some(remote) = &node.remote
                && (remote.attempts == 0
                    || remote.capability.trim().is_empty()
                    || node.parent.is_some()
                    || node.fallback.is_some()
                    || node.retries > 0)
            {
                return Err(invalid("invalid remote task or local retry policy"));
            }
            if node.worker.is_empty() || node.id != *id || self.max_children == 0 {
                return Err(invalid(format!("invalid task {id}")));
            }
            for dep in &node.dependencies {
                if !self.nodes.contains_key(dep) || !seen.insert(dep) {
                    return Err(invalid(format!(
                        "missing or duplicate dependency {dep} of {id}"
                    )));
                }
                edges.entry(dep).or_default().push(id);
            }
            degree.insert(id.as_str(), seen.len());
            if seen.is_empty() {
                ready.push_back(id.as_str());
            }
        }
        let mut order = Vec::new();
        while let Some(id) = ready.pop_front() {
            order.push(id.to_owned());
            for &target in edges.get(id).into_iter().flatten() {
                let d = degree.get_mut(target).expect("indexed task");
                *d -= 1;
                if *d == 0 {
                    ready.push_back(target);
                }
            }
        }
        if order.len() != self.nodes.len() {
            return Err(invalid("cyclic dependencies"));
        }
        Ok(order)
    }

    // 缺少任务身份时，图和 ReAct 必须一起停止。同名但不同世代的工作者不属于原分派。
    #[cfg(feature = "persist")]
    pub(crate) fn stop_unverified(
        &mut self,
        saved_workers: &HashMap<String, (Entity, u64)>,
    ) -> HashSet<Entity> {
        let mut workers = HashSet::new();
        for g in self.parallel.values_mut() {
            workers.extend(g.stop_unverified(saved_workers));
        }
        for node in self
            .nodes
            .values_mut()
            .filter(|n| n.state == TaskState::Running)
        {
            if node.remote.is_some() {
                continue;
            }
            if node.assignment_lost {
                continue;
            }
            let owner = saved_workers
                .get(&node.worker)
                .copied()
                .filter(|(entity, _)| node.assigned.is_none_or(|old| old == *entity));
            if node.assigned.is_some()
                && node.assigned_task.is_some_and(|task| task != 0)
                && !matches!(owner, Some((_, id)) if id == ReactAgent::missing_task_id())
            {
                continue;
            }
            if let Some((entity, _)) = owner {
                workers.insert(entity);
            }
            node.assigned = None;
            node.assigned_task = None;
            node.state = TaskState::Failed("unverified assignment in checkpoint".into());
            if let Some(goal) = &mut self.goal {
                goal.block_retries();
            }
        }
        workers
    }

    #[cfg(feature = "persist")]
    pub(crate) fn remap_workers(
        &mut self,
        world: &mut World,
        ids: &HashMap<Entity, Entity>,
        saved_workers: &HashMap<String, (Entity, u64)>,
    ) {
        for g in self.parallel.values_mut() {
            g.remap_workers(world, ids, saved_workers);
        }
        // 旧版快照未保存图序号。已启动的子任务属于首张图，后续图从新序号开始。
        if self.run_id.is_none()
            && self.nodes.values().any(|node| {
                node.parent.is_some() && (node.state != TaskState::Waiting || node.attempt > 0)
            })
        {
            self.run_id = Some(0);
        }
        if let Some(id) = self.run_id {
            let work = Work::ensure(world);
            work.next_run = work.next_run.max(id.saturating_add(1));
        }
        for node in self.nodes.values_mut() {
            if node.state != TaskState::Running {
                continue;
            }
            let (Some(old), Some(old_task)) = (node.assigned.take(), node.assigned_task.take())
            else {
                continue;
            };
            // 同一个槽位可能在保存前就已开始新任务。不能把过期分派重新绑定到它。
            if saved_workers.get(&node.worker) == Some(&(old, old_task))
                && let Some(&entity) = ids.get(&old)
                && let Some(agent) = world.get_mut::<ReactAgent>(entity)
                && agent.name() == node.worker
            {
                node.assigned = Some(entity);
                node.assigned_task = Some(agent.task_id());
                agent.graph_node = Some(node.id.clone());
                if node.parent.is_some() {
                    agent.child_run = self.run_id;
                }
                if agent.interrupted_effect() {
                    node.effect_pending.set(true);
                }
            } else {
                node.assignment_lost = true;
            }
        }
    }

    // 检查点可能恰好位于 ReAct 写回之后、图收取结果之前。此时即便没有模型
    // 请求也要唤醒图。只有审批及被它阻塞的依赖、工作者和子任务名额可以休眠。
    #[cfg(feature = "persist")]
    pub(crate) fn needs_tick(&self, world: &World, workers: &HashMap<String, Entity>) -> bool {
        if self.awaiting_verification()
            || self.parallel.values().any(|g| g.needs_tick(world, workers))
        {
            return true;
        }
        let parked = |agent: &ReactAgent| {
            agent.status() == AgentStatus::AwaitingApproval && !agent.has_decision()
        };
        let mut children = 0;
        for task in self
            .active_nodes()
            .filter(|n| n.state == TaskState::Running)
        {
            if !task
                .assigned_worker(world)
                .is_some_and(|(_, agent)| parked(agent))
            {
                return true;
            }
            children += usize::from(task.parent.is_some());
        }
        if self.failed_goal().is_some() {
            return false;
        }
        self.dispatch_candidates()
            .filter(|n| n.state == TaskState::Waiting)
            .any(|task| {
                if self.failed_dependency(task).is_some() {
                    return true;
                }
                if !self.dependencies_finished(task) {
                    return false;
                }
                if let Some(parent) = &task.parent {
                    return children < self.max_children
                        || !workers.contains_key(parent)
                        || workers.contains_key(&task.worker);
                }
                !workers
                    .get(&task.worker)
                    .and_then(|&id| world.get::<ReactAgent>(id))
                    .is_some_and(parked)
            })
    }

    fn failed_dependency<'a>(&self, task: &'a GraphTask) -> Option<&'a String> {
        task.dependencies
            .iter()
            .find(|d| matches!(self.nodes[*d].state, TaskState::Failed(_)))
    }

    fn dependencies_finished(&self, task: &GraphTask) -> bool {
        task.dependencies
            .iter()
            .all(|d| matches!(self.nodes[d].state, TaskState::Finished(_)))
    }

    // 运行中的节点一定在活动集内。结构变更或检查点恢复后首帧再遍历全部节点。
    fn active_nodes(&self) -> impl Iterator<Item = &GraphTask> {
        self.frontier
            .iter()
            .flat_map(|f| f.active.values().map(|id| &self.nodes[id]))
            .chain(
                self.frontier
                    .is_none()
                    .then(|| self.nodes.values())
                    .into_iter()
                    .flatten(),
            )
    }

    // 本帧完成的节点可能立刻解锁下一层。只把等待中的直接后继计入权限预读，
    // 不把重复的后继算进运行中的子任务数。
    fn dispatch_candidates(&self) -> impl Iterator<Item = &GraphTask> {
        self.active_nodes()
            .chain(self.frontier.iter().flat_map(|f| {
                f.active
                    .values()
                    .filter(|id| self.nodes[*id].state != TaskState::Waiting)
                    .filter_map(|id| f.downstream.get(id))
                    .flatten()
                    .map(|(_, id)| &self.nodes[id])
                    .filter(|n| n.state == TaskState::Waiting)
            }))
    }

    // 收取已有结果只需读取工作者。只有未完成节点可能用来接收新问题的
    // 常驻工作者（包括重试和备用）才需要写入权限。
    fn dispatch_shards(&self, world: &World) -> u16 {
        let mut names = HashSet::new();
        for node in self
            .dispatch_candidates()
            .chain(self.parallel.values().flat_map(Self::dispatch_candidates))
            .filter(|node| matches!(node.state, TaskState::Waiting | TaskState::Running))
        {
            if node.remote.is_some() {
                continue;
            }
            if node.parent.is_none() && (node.state == TaskState::Waiting || node.retries > 0) {
                names.insert(node.worker.as_str());
            }
            if let Some(fallback) = &node.fallback {
                names.insert(fallback.as_str());
            }
        }
        if names.is_empty() {
            return 0;
        }
        // 预读与实际分派都重新检查世代、名称和状态。缺少映射时退回完整查找。
        let mut mask = 0;
        if names.iter().all(|name| {
            let Some(&id) = self.workers.by_name.get(*name) else {
                return false;
            };
            let Some(a) = world.get::<ReactAgent>(id).filter(|a| a.name() == *name) else {
                return false;
            };
            if !matches!(
                a.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            ) {
                mask |= Shard::of(id).bit();
            }
            true
        }) {
            return mask;
        }
        world
            .query::<(&ReactAgent, Entity)>()
            .filter(|(agent, _)| {
                names.contains(agent.name())
                    && !matches!(
                        agent.status(),
                        AgentStatus::Working | AgentStatus::AwaitingApproval
                    )
            })
            .fold(0, |mask, (_, id)| mask | Shard::of(id).bit())
    }

    fn needs_structure(&self, world: &World) -> bool {
        if self.parallel.values().any(|g| g.needs_structure(world)) {
            return true;
        }
        let mut running = 0;
        let mut waiting = false;
        for task in self
            .dispatch_candidates()
            .filter(|task| task.parent.is_some())
        {
            match task.state {
                TaskState::Waiting => waiting = true,
                TaskState::Running => {
                    if !task.assigned_worker(world).is_some_and(|(_, agent)| {
                        matches!(
                            agent.status(),
                            AgentStatus::Working | AgentStatus::AwaitingApproval
                        )
                    }) {
                        return true;
                    }
                    running += 1;
                }
                _ => {}
            }
        }
        waiting && running < self.max_children
    }

    fn contains_remote(&self) -> bool {
        self.frontier.as_ref().map_or_else(
            || self.nodes.values().any(|n| n.remote.is_some()),
            |f| f.remote,
        ) || self.parallel.values().any(Self::contains_remote)
    }

    fn tick(&mut self, world: &mut World) -> SysResult {
        let mut wake = false;
        let mut index = std::mem::take(&mut self.workers);
        let renamed = index.refresh(world);
        if !index.duplicates.is_empty() {
            return Err(invalid("duplicate agent names"));
        }
        let mut owners = HashMap::new();
        if self.parallel.is_empty() {
            wake = self.advance(world, 0, &owners, &mut index.by_name, renamed)?;
        } else {
            // 本帧开始时仍归另一张图所有的工作者，须先交还结果才能接收新任务。
            for (&id, g) in &self.parallel {
                for node in g.active_nodes().filter(|n| n.state == TaskState::Running) {
                    if let Some(worker) = node.assigned {
                        owners.insert(worker, id);
                    }
                }
            }
            let mut order: Vec<_> = self.parallel.iter_mut().collect();
            order.sort_by_key(|(id, g)| (std::cmp::Reverse(g.priority), **id));
            for (&id, g) in order {
                g.cluster_run.clone_from(&self.cluster_run);
                wake |= g.advance(world, id, &owners, &mut index.by_name, renamed)?;
            }
        }
        self.workers = index;
        Work::ensure(world).set_owned("task_graph", wake, "task_graph");
        Ok(())
    }
    fn advance(
        &mut self,
        world: &mut World,
        id_scope: u64,
        owners: &HashMap<Entity, u64>,
        agents: &mut HashMap<String, Entity>,
        renamed: bool,
    ) -> SysResult<bool> {
        if self.progress().is_some_and(|p| p.outcome().is_some()) {
            return Ok(false);
        }
        if self.frontier.is_none() {
            self.frontier = Some(Frontier::build(self.order()?, &self.nodes));
        }
        if self.goal.is_some() {
            let changed = if world.tracks_component::<WorkerProfile>() {
                world.changed_shards::<WorkerProfile>(&mut self.profiles, |_, _| {}) != 0
            } else {
                self.profiles = Default::default();
                true
            };
            if renamed || changed || !self.preflight {
                self.check_offers(world, agents);
            }
        }
        // 新节点首次分派前统一预检。运行期间工作者离开只影响相关节点。
        if !self.preflight {
            let reserved: HashSet<_> = self
                .nodes
                .values()
                .filter(|node| node.parent.is_some())
                .map(|node| node.worker.as_str())
                .collect();
            for task in self.nodes.values().filter(|task| {
                task.state == TaskState::Waiting && !task.checked && task.remote.is_none()
            }) {
                if task.parent.is_some() && agents.contains_key(&task.worker) {
                    return Err(invalid(format!(
                        "child name already in use: {}",
                        task.worker
                    )));
                }
                let permanent = task.parent.as_ref().unwrap_or(&task.worker);
                for name in std::iter::once(permanent).chain(task.fallback.iter()) {
                    if reserved.contains(name.as_str()) || !agents.contains_key(name) {
                        return Err(invalid(format!("unknown or temporary worker {name}")));
                    }
                }
            }
            for node in self.nodes.values_mut() {
                node.checked = true;
            }
            self.preflight = true;
        }
        let mut children = 0;
        let mut wake = false;
        // 先回收已完成的子任务，再分派；审批挂起本身不消耗帧预算。
        let mut frontier = match self.frontier.take() {
            Some(f) => f,
            None => Frontier::build(self.order()?, &self.nodes),
        };
        for id in frontier.active.values() {
            let task = self.nodes.get_mut(id).expect("indexed node");
            if task.state != TaskState::Running {
                continue;
            }
            if task.remote.is_some() {
                continue;
            }
            let assignment = task.assigned_worker(world);
            let assigned = assignment.map(|(entity, _)| entity);
            let worker = assignment.map(|(_, agent)| agent);
            let interrupted =
                task.effect_pending.get() || worker.is_some_and(ReactAgent::interrupted_effect);
            task.state = match worker {
                None if interrupted => {
                    TaskState::Failed("worker disappeared during an interrupted write".into())
                }
                None => TaskState::Failed("worker disappeared".into()),
                Some(worker) => match worker.status() {
                    AgentStatus::Finished => {
                        if self
                            .progress
                            .as_ref()
                            .is_some_and(|p| p.current().target == task.id)
                        {
                            task.receipt = Some((worker.spend(), worker.elapsed()));
                        }
                        TaskState::Finished(worker.answer().unwrap_or_default().into())
                    }
                    AgentStatus::Failed | AgentStatus::Idle => {
                        TaskState::Failed(worker.error().unwrap_or("worker inactive").into())
                    }
                    AgentStatus::Working | AgentStatus::AwaitingApproval => {
                        if task.parent.is_some() {
                            children += 1;
                        }
                        wake |= worker.awaits_model() || worker.has_decision();
                        continue;
                    }
                },
            };
            if (interrupted || task.assignment_lost)
                && let Some(goal) = &mut self.goal
            {
                goal.block_retries();
            }
            task.assigned = None;
            task.assigned_task = None;
            task.assignment_lost = false;
            task.effect_pending.set(false);
            if task.parent.is_some()
                && let Some(entity) = assigned
            {
                agents.remove(&task.worker);
                world.despawn(entity);
            }
            if !interrupted && matches!(task.state, TaskState::Failed(_)) {
                // 同名实体已被其他任务占用时不能覆盖它，转入备用工作者或保留失败。
                let can_retry = match &task.parent {
                    Some(parent) => {
                        agents.contains_key(parent) && !agents.contains_key(&task.worker)
                    }
                    None => assigned.is_some(),
                };
                if task.retries > 0 && can_retry {
                    task.retries -= 1;
                    task.attempt += 1;
                    task.state = TaskState::Waiting;
                } else {
                    task.use_fallback(agents);
                }
            }
        }
        let mut inspect = std::mem::take(&mut frontier.active);
        let mut ready = Vec::new();
        while let Some((rank, key)) = inspect.pop_first() {
            let id = &key;
            let node = &self.nodes[id];
            if node.state == TaskState::Running {
                frontier.active.insert(rank, key);
                continue;
            }
            if node.state != TaskState::Waiting {
                inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
                continue;
            }
            if let Some(dep) = self.failed_dependency(node) {
                let reason = format!("dependency {dep} failed");
                self.nodes.get_mut(id).unwrap().state = TaskState::Failed(reason);
                inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
            } else if self.dependencies_finished(node) {
                let unavailable = match &node.parent {
                    Some(parent) => {
                        !agents.contains_key(parent) || agents.contains_key(&node.worker)
                    }
                    None => !agents.contains_key(&node.worker),
                };
                if unavailable && node.remote.is_none() {
                    let node = self.nodes.get_mut(id).unwrap();
                    node.state = TaskState::Failed("worker unavailable".into());
                    node.use_fallback(agents);
                    if node.state != TaskState::Waiting {
                        inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
                        continue;
                    }
                }
                frontier.active.insert(rank, key.clone());
                ready.push(key);
            }
        }
        self.frontier = Some(frontier);
        // 目标失效后只收取在途结果。新计划的工作者可能位于其他分片，留到下一帧分派。
        if self.failed_goal().is_some() {
            ready.clear();
            wake |= self.replan(world);
        }
        ready.sort_by(|a, b| {
            self.nodes[b]
                .priority
                .cmp(&self.nodes[a].priority)
                .then(a.cmp(b))
        });
        for id in &ready {
            let node = &self.nodes[id];
            let mut question = node.question.clone();
            for dep in &node.dependencies {
                if let TaskState::Finished(answer) = &self.nodes[dep].state {
                    question.push_str(&format!("\n[{dep}] {answer}"));
                }
            }
            if node.remote.is_some() {
                let node = self.nodes.get_mut(id).unwrap();
                let remote = node.remote.as_mut().unwrap();
                remote.prompt = Some(question);
                remote.dispatched = false;
                node.state = TaskState::Running;
                wake = true;
                continue;
            }
            let worker = node.worker.clone();
            let entity = if let Some(parent) = &node.parent {
                if children >= self.max_children {
                    continue;
                }
                if agents.contains_key(&worker) {
                    return Err(invalid(format!("child name already in use: {worker}")));
                }
                let parent = agents
                    .get(parent)
                    .and_then(|e| world.get::<ReactAgent>(*e))
                    .ok_or_else(|| invalid(format!("missing parent {parent}")))?;
                let child = parent.child(&worker);
                let entity = world.spawn_with((child,));
                agents.insert(worker.clone(), entity);
                children += 1;
                entity
            } else {
                *agents
                    .get(&worker)
                    .ok_or_else(|| invalid(format!("unknown worker {worker}")))?
            };
            let agent = world.get::<ReactAgent>(entity).expect("indexed worker");
            if owners.get(&entity).is_some_and(|owner| *owner != id_scope) {
                wake |= !matches!(
                    agent.status(),
                    AgentStatus::Working | AgentStatus::AwaitingApproval
                );
                continue;
            }
            if matches!(
                agent.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            ) {
                wake |= agent.awaits_model() || agent.has_decision();
                continue;
            }
            // 首次实际分派时编号。复用已借用的 Work 列，常驻任务无需结构写锁。
            let run = *self.run_id.get_or_insert_with(|| {
                let work = Work::ensure(world);
                let run = work.next_run;
                work.next_run += 1;
                run
            });
            let agent = world.get_mut::<ReactAgent>(entity).expect("indexed worker");
            agent.push_question(question);
            let task = self.nodes.get_mut(id).unwrap();
            task.assigned = Some(entity);
            task.assigned_task = Some(agent.task_id());
            agent.assign_graph_node(&task.id, run, task.attempt, task.parent.is_some());
            task.state = TaskState::Running;
            wake = true;
            if let Some(observer) = world.resource_mut::<Observer>() {
                observer.note("task_graph", format!("{id} assigned to {worker}"));
            }
        }
        Ok(wake)
    }
}

/// 将任务图作为普通系统接入调度器。
pub struct GraphDriver;

#[async_trait]
impl System for GraphDriver {
    fn name(&self) -> &str {
        "task_graph"
    }
    fn access(&self) -> Access {
        agent_events()
            .and_read_component::<WorkerProfile>()
            .and_write_resource::<TaskGraph>()
            .and_write_resource::<Work>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        self.drive(ctx, false).await
    }
}

impl GraphDriver {
    async fn drive(&self, ctx: SystemContext, distributed: bool) -> SysResult {
        // 常驻智能体原地更新。子任务创建、回收与图状态一起提交，后续 ReAct
        // 若在同帧使用这些分派，调度器会在它开始前建立依赖边界。
        let probe = Access::read_component::<ReactAgent>().and_read_resource::<TaskGraph>();
        let mut mask = ctx
            .world
            .with_access(&probe, |world| {
                world.resource::<TaskGraph>().map(|graph| {
                    if !distributed && graph.contains_remote() {
                        Err(invalid("remote tasks require ClusterDriver"))
                    } else {
                        Ok(graph.dispatch_shards(world))
                    }
                })
            })
            .await
            .ok_or_else(|| invalid("missing TaskGraph"))??;
        let result = loop {
            let access = Shard::all().filter(|shard| shard.bit() & mask != 0).fold(
                Access::tracked_component::<ReactAgent>()
                    .and_tracked_component::<WorkerProfile>()
                    .and_write_resource::<TaskGraph>()
                    .and_write_resource::<Observer>()
                    .and_write_resource::<Work>(),
                |access, shard| access.and_write_shard::<ReactAgent>(shard),
            );
            let attempt = ctx
                .world
                .with_existing(&access, |world| {
                    let Some(graph) = world.resource::<TaskGraph>() else {
                        return Ok(Some(Err(invalid("missing TaskGraph"))));
                    };
                    if world.resource::<Work>().is_none() || graph.needs_structure(world) {
                        return Ok(None);
                    }
                    // 预读后工作者可能刚刚完成。扩大权限并重新借用，绝不在旧视图中越权写入。
                    if mask != u16::MAX {
                        let needed = graph.dispatch_shards(world);
                        if needed & !mask != 0 {
                            return Err(needed);
                        }
                    }
                    Ok(Some(run_graph(world)))
                })
                .await;
            match attempt {
                Ok(result) => break result,
                Err(missing) => mask |= missing,
            }
        };
        match result {
            Some(result) => result,
            None if ctx.defer_structure(self.access(), run_graph) => Ok(()),
            None => ctx.with_world_mut(run_graph).await,
        }
    }
}

fn run_graph(world: &mut World) -> SysResult {
    let slot = world
        .resource_mut::<TaskGraph>()
        .ok_or_else(|| invalid("missing TaskGraph"))?;
    let mut graph = std::mem::take(slot);
    let result = graph.tick(world);
    *world
        .resource_mut::<TaskGraph>()
        .expect("graph slot retained") = graph;
    result
}
